//! Finds the DLLs that a program imports, and puts the program and its DLLs in the order in which they start. A finder
//! that the caller supplies gives the bytes of each DLL by its import name. Nothing here reserves memory or calls Windows.
//!
//! Finding goes breadth first from the program. That is the order in which Windows was seen to map two DLLs (see
//! `crates/retax-loader/tests/windows_order.rs`), and it is not proven for a larger graph. Ordering is a depth first
//! walk, so every DLL comes after the DLLs that it imports, except across a loop, which is refused, and the program
//! comes last.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};

use retax_pe::{MAX_TOTAL_IMPORTS, PeFile, parse};

use crate::checks::{check_library, check_supported};
use crate::error::{LoadError, combine};
use crate::imports::{escape_control, is_plain_library_name};

/// Gives the bytes of the library with the given import name. `Ok(None)` says that the library is not beside the program,
/// and `Err(reason)` says that it is refused. The loader calls it with a plain library name only, at most once for each
/// name, ignoring ASCII case. The finder is not called after a cap has been reported: `MAX_MODULES`,
/// `MAX_TOTAL_BYTES` or the cap on imported functions, `retax_pe::MAX_TOTAL_IMPORTS` for the program and its DLLs
/// together.
pub type FindLibrary<'a> = dyn FnMut(&str) -> Result<Option<Vec<u8>>, String> + 'a;

/// The most modules in one run, which counts the program: the program and 255 DLLs. `MAX_TOTAL_BYTES` and the cap on
/// imported functions are the other caps of a run, and the search stops at whichever is reached first.
pub const MAX_MODULES: usize = 256;

/// The most bytes of DLL files in one run, summed over the files that the finder gives, also one that is then
/// rejected. The file that goes over a cap is read before it is refused. The program is not counted. Like the other caps of a run, it is reported once, and then the search stops.
pub(crate) const MAX_TOTAL_BYTES: u64 = 4 << 30;

/// The program or one DLL.
pub(crate) struct Module<'a> {
    /// The import name, escaped with `escape_control`, as it was first written. It is empty for the program.
    pub(crate) name: String,
    pub(crate) bytes: Cow<'a, [u8]>,
    pub(crate) pe: PeFile,
}

/// What an import name stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Library {
    /// The module at this index of `ModuleSet::modules`.
    Beside(usize),
    /// The finder refused the file, the file failed the parse or the checks, or a cap was reached: `MAX_MODULES` on the
    /// count, `MAX_TOTAL_BYTES` on the bytes, or the cap on imported functions. Its problem is in `problems`, except for
    /// a name asked after a cap has been reported, which is `Broken` with no problem of its own.
    Broken,
    /// The finder says that the file is not beside the program.
    Elsewhere,
}

/// The program, the DLLs that it needs, and what went wrong while looking for them.
pub(crate) struct ModuleSet<'a> {
    /// In start order: each DLL after the DLLs that it imports, except across a loop, which is refused. The program is
    /// last.
    pub(crate) modules: Vec<Module<'a>>,
    /// Each import name, in lowercase, with what it stands for. A name that is not plain is not in it.
    pub(crate) libraries: HashMap<String, Library>,
    /// Each refusal found so far, in the order found.
    pub(crate) problems: Vec<LoadError>,
    /// The indices into `modules` of the DLLs, in the order they were found. Windows was seen to map two DLLs in this
    /// order (see `crates/retax-loader/tests/windows_order.rs`), and that is not proven for a larger graph.
    pub(crate) discovery: Vec<usize>,
}

/// Finds every DLL that `program` imports, directly or through another DLL, by calling `find` once for each plain
/// import name, and puts the modules in start order. `program_pe` is the parse of `program`, which the caller has
/// checked. A name that is not plain is skipped, and is not asked for.
///
/// A refusal from the finder, a file that does not parse, a file that fails `check_library`, a count over
/// `MAX_MODULES`, a total over `MAX_TOTAL_BYTES`, imports over `MAX_TOTAL_IMPORTS` and a loop of DLLs that import each
/// other are each added to `problems`. Only the first loop found is added. A loop does not stop the order: its last link is left out, so every
/// module still has a place.
pub(crate) fn find_modules<'a>(
    program: &'a [u8],
    program_pe: PeFile,
    find: &mut FindLibrary<'_>,
) -> ModuleSet<'a> {
    let mut found = Found::new(program, program_pe);
    let mut queue = VecDeque::from([0usize]);
    while let Some(current) = queue.pop_front() {
        let names: Vec<String> = found.modules.get(current).map_or_default(|module| {
            module
                .pe
                .imports
                .iter()
                .map(|lib| lib.name.clone())
                .collect()
        });
        for name in names.into_iter().filter(|name| is_plain_library_name(name)) {
            let library = found.look_up(&name, find, &mut queue);
            if let Library::Beside(target) = library
                && let Some(list) = found.edges.get_mut(current)
                && !list.contains(&target)
            {
                list.push(target);
            }
        }
    }
    found.into_ordered()
}

/// The state of the search for DLLs. Module `i` has its imports' targets in `edges[i]`.
struct Found<'a> {
    modules: Vec<Module<'a>>,
    /// For each module, the DLLs it imports that are beside the program, in import order, with no repeats.
    edges: Vec<Vec<usize>>,
    libraries: HashMap<String, Library>,
    problems: Vec<LoadError>,
    /// Whether a cap has been reported: `MAX_MODULES` on the count, `MAX_TOTAL_BYTES` on the bytes, or `import_limit`
    /// on the imported functions. After it, no new name is asked for.
    full: bool,
    /// The bytes of every file that the finder has given, summed, to check each new file against `byte_limit`.
    total: u64,
    /// The functions that the program and the admitted DLLs import, summed.
    imports: u64,
    /// The most that `imports` may be. It is `MAX_TOTAL_IMPORTS`, and a field so that a test can use a small one.
    import_limit: u64,
    /// The most that `total` may be. It is `MAX_TOTAL_BYTES`, and a field so that a test can use a small one.
    byte_limit: u64,
}

impl<'a> Found<'a> {
    /// The search before any name has been asked for, with the program as its one module.
    fn new(program: &'a [u8], program_pe: PeFile) -> Self {
        Self {
            imports: imported_functions(&program_pe),
            modules: vec![Module {
                name: String::new(),
                bytes: Cow::Borrowed(program),
                pe: program_pe,
            }],
            edges: vec![Vec::new()],
            libraries: HashMap::new(),
            problems: Vec::new(),
            full: false,
            total: 0,
            import_limit: u64::from(MAX_TOTAL_IMPORTS),
            byte_limit: MAX_TOTAL_BYTES,
        }
    }

    /// What the import name `name`, a plain name, stands for. The first time a name is seen, in any case, the finder is
    /// asked, and a DLL that it gives is added to the modules and to `queue`.
    fn look_up(
        &mut self,
        name: &str,
        find: &mut FindLibrary<'_>,
        queue: &mut VecDeque<usize>,
    ) -> Library {
        let key = name.to_ascii_lowercase();
        if let Some(&known) = self.libraries.get(&key) {
            return known;
        }
        let library = self.ask(name, find);
        if let Library::Beside(index) = library {
            queue.push_back(index);
        }
        self.libraries.insert(key, library);
        library
    }

    /// Asks the finder for `name`, and checks what it gives. Three caps stop the search: `MAX_MODULES` on the count of
    /// modules, `MAX_TOTAL_BYTES` on the bytes of the files that the finder gives, and `import_limit` on the imported
    /// functions, which `add` checks. When one is reached it is reported once, and no later name is asked for.
    fn ask(&mut self, name: &str, find: &mut FindLibrary<'_>) -> Library {
        if self.full {
            return Library::Broken;
        }
        match find(name) {
            Ok(None) => Library::Elsewhere,
            Err(reason) => {
                self.refuse(name, LoadError::Refused(reason));
                Library::Broken
            }
            Ok(Some(_)) if self.modules.len() >= MAX_MODULES => {
                self.full = true;
                self.problems.push(LoadError::Refused(format!(
                    "more than {MAX_MODULES} modules"
                )));
                Library::Broken
            }
            Ok(Some(bytes)) if over_total(self.total, bytes.len(), self.byte_limit) => {
                self.full = true;
                self.problems.push(LoadError::Refused(
                    "the DLL files together are over 4 GiB".to_string(),
                ));
                Library::Broken
            }
            Ok(Some(bytes)) => {
                // Counted before admission, so that a file that is rejected counts too. `over_total` refused any length
                // that does not fit in a u64, so the fallback is not used.
                let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                self.total = self.total.saturating_add(length);
                match admit(bytes) {
                    Ok((pe, bytes)) => self.add(name, pe, bytes),
                    Err(error) => {
                        self.refuse(name, error);
                        Library::Broken
                    }
                }
            }
        }
    }

    /// Adds the DLL `name`, which has passed its checks, to the modules. A DLL whose imports would take the sum of all
    /// imports over `import_limit` is not added: that is reported once, and the search stops.
    fn add(&mut self, name: &str, pe: PeFile, bytes: Vec<u8>) -> Library {
        let imports = self.imports.saturating_add(imported_functions(&pe));
        if imports > self.import_limit {
            self.full = true;
            self.problems.push(LoadError::Refused(format!(
                "the program and its DLLs import more than {} functions",
                self.import_limit
            )));
            return Library::Broken;
        }
        self.imports = imports;
        self.modules.push(Module {
            name: escape_control(name),
            bytes: Cow::Owned(bytes),
            pe,
        });
        self.edges.push(Vec::new());
        Library::Beside(self.modules.len().saturating_sub(1))
    }

    /// Records `error` as a problem in the DLL `name`.
    fn refuse(&mut self, name: &str, error: LoadError) {
        self.problems.push(LoadError::InModule {
            module: escape_control(name),
            error: Box::new(error),
        });
    }

    /// Puts the modules in start order, and the indices in `libraries` and the discovery order in step with it.
    fn into_ordered(self) -> ModuleSet<'a> {
        let Self {
            modules,
            edges,
            mut libraries,
            mut problems,
            ..
        } = self;
        let order = start_order(&modules, &edges, &mut problems);
        // Every module is reached from the program, so the order has them all. A gap would leave a module out, so it is
        // refused, and the load stops with the other problems.
        if order.len() != modules.len() {
            problems.push(LoadError::Refused(
                "internal: the module order is incomplete".to_string(),
            ));
        }
        // Where each module, by its index in the order found, goes in the start order.
        let mut position = vec![0usize; modules.len()];
        for (new, &old) in order.iter().enumerate() {
            if let Some(slot) = position.get_mut(old) {
                *slot = new;
            }
        }
        let discovery = (1..modules.len())
            .filter_map(|old| position.get(old).copied())
            .collect();
        for library in libraries.values_mut() {
            if let Library::Beside(old) = library {
                *old = position.get(*old).copied().unwrap_or(*old);
            }
        }
        let mut waiting: Vec<Option<Module<'a>>> = modules.into_iter().map(Some).collect();
        let modules = order
            .iter()
            .filter_map(|&old| waiting.get_mut(old).and_then(Option::take))
            .collect();
        ModuleSet {
            modules,
            libraries,
            problems,
            discovery,
        }
    }
}

/// Parses and checks the bytes of a DLL. Gives the parse and the bytes back.
fn admit(bytes: Vec<u8>) -> Result<(PeFile, Vec<u8>), LoadError> {
    let pe = parse(&bytes).map_err(LoadError::Parse)?;
    check_library(&pe)?;
    Ok((pe, bytes))
}

/// The functions that `pe` imports, summed over its libraries.
fn imported_functions(pe: &PeFile) -> u64 {
    pe.imports.iter().fold(0u64, |count, library| {
        count.saturating_add(u64::try_from(library.entries.len()).unwrap_or(u64::MAX))
    })
}

/// Whether a DLL file of `next` bytes, after `total` bytes of DLL files, goes over `limit`. A length that does not
/// fit in a `u64` is over.
fn over_total(total: u64, next: usize, limit: u64) -> bool {
    match u64::try_from(next) {
        Ok(next) => total.saturating_add(next) > limit,
        Err(_) => true,
    }
}

/// How far the walk of `start_order` has come to a module.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Colour {
    /// Not reached.
    White,
    /// On the walk's path now.
    Grey,
    /// Done.
    Black,
}

/// The indices of `modules` in start order, from a depth first walk from module 0, the program, along `edges` in
/// import order. A module comes after everything it imports, except across a loop, which is refused, and the program is
/// last. An edge to a module on the path now is a loop. The first one is added to `problems`, the later ones are not
/// reported, and no loop edge is followed. Every module is reached from the program, so every module has a place.
fn start_order(
    modules: &[Module<'_>],
    edges: &[Vec<usize>],
    problems: &mut Vec<LoadError>,
) -> Vec<usize> {
    let mut colours = vec![Colour::White; modules.len()];
    let mut order = Vec::with_capacity(modules.len());
    // The path of the walk: each module with the position of its next edge.
    let mut path: Vec<(usize, usize)> = vec![(0, 0)];
    // Whether a loop has been reported. Only the first one is, so that a dense cycle gives one message.
    let mut loop_reported = false;
    set_colour(&mut colours, 0, Colour::Grey);
    while let Some(frame) = path.last_mut() {
        let module = frame.0;
        let target = edges
            .get(module)
            .and_then(|list| list.get(frame.1))
            .copied();
        frame.1 = frame.1.saturating_add(1);
        let Some(target) = target else {
            path.pop();
            set_colour(&mut colours, module, Colour::Black);
            order.push(module);
            continue;
        };
        match colours.get(target).copied().unwrap_or(Colour::Black) {
            Colour::White => {
                set_colour(&mut colours, target, Colour::Grey);
                path.push((target, 0));
            }
            Colour::Grey if !loop_reported => {
                loop_reported = true;
                problems.push(loop_error(modules, &path, target));
            }
            Colour::Grey | Colour::Black => {}
        }
    }
    order
}

/// Records that module `index` is now `colour`.
fn set_colour(colours: &mut [Colour], index: usize, colour: Colour) {
    if let Some(slot) = colours.get_mut(index) {
        *slot = colour;
    }
}

/// The refusal for a loop that ends in `target`, a module on `path`: the names from `target` to the end of the path, and
/// `target` again, joined with ` -> `. A DLL that imports itself prints as `a.dll -> a.dll`.
fn loop_error(modules: &[Module<'_>], path: &[(usize, usize)], target: usize) -> LoadError {
    let from = path
        .iter()
        .position(|&(module, _)| module == target)
        .unwrap_or(0);
    let name = |index: usize| modules.get(index).map_or("", |module| module.name.as_str());
    let names: Vec<&str> = path
        .get(from..)
        .unwrap_or_default()
        .iter()
        .map(|&(module, _)| name(module))
        .chain(Some(name(target)))
        .collect();
    LoadError::Refused(format!(
        "DLLs import each other in a loop: {}",
        names.join(" -> ")
    ))
}

/// The names of the DLLs that `program` imports, directly or through other DLLs, in start order: each DLL comes after
/// the DLLs that it imports, except across a loop, which is refused. The names are the import names as first written,
/// escaped with `escape_control`. A library that the finder says is not beside the program is not listed. This is
/// public so that tests can see how finding and ordering work, without loading anything.
///
/// # Errors
///
/// Returns `Parse` if `program` is not a PE file that the parser accepts, and the refusal of `check_supported` if the
/// loader does not support it, both before the finder is called. Then returns every problem that finding the DLLs met,
/// as `combine` gives them: a refusal from the finder, a file that does not parse or is not a supported DLL, more
/// than `MAX_MODULES` modules, more than `MAX_TOTAL_BYTES` of DLL files, more than `retax_pe::MAX_TOTAL_IMPORTS`
/// imported functions, and DLLs that import each other in a loop.
pub fn module_names(program: &[u8], find: &mut FindLibrary<'_>) -> Result<Vec<String>, LoadError> {
    let set = checked_set(program, find)?;
    let names = set.modules.iter().map(|module| module.name.clone());
    // The program, which has no name, is last.
    Ok(names.take(set.modules.len().saturating_sub(1)).collect())
}

/// Like `module_names`, but in the order in which the DLLs were found: breadth first from the program, each DLL's imports
/// in file order. Windows was seen to map two DLLs in this order, and to give a new thread's attach events in it (see
/// `crates/retax-loader/tests/windows_order.rs`); that is not proven for a larger graph. This is public only for tests.
///
/// # Errors
///
/// The same as `module_names`.
#[doc(hidden)]
pub fn discovery_names(
    program: &[u8],
    find: &mut FindLibrary<'_>,
) -> Result<Vec<String>, LoadError> {
    let set = checked_set(program, find)?;
    Ok(set
        .discovery
        .iter()
        .filter_map(|&index| set.modules.get(index))
        .map(|module| module.name.clone())
        .collect())
}

/// Parses and checks `program`, finds its modules, and returns them if no problem was found.
fn checked_set<'a>(
    program: &'a [u8],
    find: &mut FindLibrary<'_>,
) -> Result<ModuleSet<'a>, LoadError> {
    let pe = parse(program).map_err(LoadError::Parse)?;
    check_supported(&pe)?;
    let mut set = find_modules(program, pe, find);
    combine(std::mem::take(&mut set.problems))?;
    Ok(set)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::collections::HashMap;

    use retax_pe::{ImportEntry, ImportLibrary, MAX_TOTAL_IMPORTS, PeFile};

    use super::{Found, Library, LoadError, MAX_TOTAL_BYTES, Module, over_total};

    /// A module with no sections or tables.
    fn module(name: &str) -> Module<'static> {
        Module {
            name: name.to_string(),
            bytes: Cow::Borrowed(&[]),
            pe: PeFile {
                machine: 0x8664,
                characteristics: 0x2022,
                image_base: 0x1_8000_0000,
                entry_point_rva: 0,
                section_alignment: 0x1000,
                file_alignment: 0x200,
                size_of_image: 0x1000,
                size_of_headers: 0x200,
                subsystem: 3,
                dll_characteristics: 0x160,
                data_directories: Vec::new(),
                sections: Vec::new(),
                imports: Vec::new(),
                delay_imports: Vec::new(),
                exports: None,
                tls: None,
                relocations: Vec::new(),
                exceptions: Vec::new(),
            },
        }
    }

    #[test]
    fn a_module_that_the_program_cannot_reach_is_an_internal_refusal() {
        // The finder only adds a DLL that something imports, so this cannot happen. The second module has no edge to it.
        let found = Found {
            modules: vec![module(""), module("a.dll")],
            edges: vec![Vec::new(), Vec::new()],
            libraries: HashMap::new(),
            problems: Vec::new(),
            full: false,
            total: 0,
            imports: 0,
            import_limit: 0,
            byte_limit: 0,
        };
        let set = found.into_ordered();
        assert_eq!(
            set.problems,
            [LoadError::Refused(
                "internal: the module order is incomplete".to_string()
            )]
        );
    }

    /// A parse that imports from one library for each of `counts`, that many functions from it.
    fn importing(counts: &[u16]) -> PeFile {
        let mut pe = module("").pe;
        pe.imports = counts
            .iter()
            .map(|&count| ImportLibrary {
                name: "b.dll".to_string(),
                address_table_rva: 0,
                entries: (0..count).map(ImportEntry::Ordinal).collect(),
            })
            .collect();
        pe
    }

    #[test]
    fn the_imports_of_the_program_and_its_dlls_together_may_reach_the_limit_and_not_pass_it() {
        let mut found = Found::new(&[], importing(&[1, 1]));
        assert_eq!(found.import_limit, u64::from(MAX_TOTAL_IMPORTS));
        found.import_limit = 5;

        let at_the_limit = found.add("a.dll", importing(&[2, 1]), Vec::new());
        assert_eq!(at_the_limit, Library::Beside(1));
        let over = found.add("b.dll", importing(&[1]), Vec::new());

        assert_eq!(over, Library::Broken);
        assert_eq!(found.modules.len(), 2, "the DLL is not admitted");
        assert_eq!(
            found.problems,
            [LoadError::Refused(
                "the program and its DLLs import more than 5 functions".to_string()
            )]
        );
        let mut asked = false;
        let later = found.ask("c.dll", &mut |_| {
            asked = true;
            Ok(None)
        });
        assert_eq!(
            (later, asked),
            (Library::Broken, false),
            "the search stopped"
        );
    }

    #[test]
    fn a_rejected_file_counts_towards_the_byte_limit() {
        let mut found = Found::new(&[], module("").pe);
        assert_eq!(found.byte_limit, MAX_TOTAL_BYTES);
        found.byte_limit = 20;
        let mut calls = 0;
        // Ten bytes that do not parse, for any name.
        let mut find = |_: &str| {
            calls += 1;
            Ok(Some(vec![0u8; 10]))
        };

        for name in ["a.dll", "b.dll", "c.dll", "d.dll"] {
            assert_eq!(found.ask(name, &mut find), Library::Broken, "{name}");
        }

        assert_eq!(
            calls, 3,
            "two files reach the limit, the third passes it and stops the search"
        );
        assert_eq!(found.problems.len(), 3, "{:?}", found.problems);
        assert_eq!(
            found.problems.last(),
            Some(&LoadError::Refused(
                "the DLL files together are over 4 GiB".to_string()
            ))
        );
    }

    #[test]
    fn the_total_is_over_the_cap_only_past_it() {
        assert!(!over_total(0, 0, MAX_TOTAL_BYTES), "no DLL file yet");
        assert!(
            !over_total(MAX_TOTAL_BYTES - 1, 1, MAX_TOTAL_BYTES),
            "exactly at the cap"
        );
        assert!(
            over_total(MAX_TOTAL_BYTES, 1, MAX_TOTAL_BYTES),
            "one byte over the cap"
        );
        assert!(
            over_total(MAX_TOTAL_BYTES - 1, 2, MAX_TOTAL_BYTES),
            "two bytes over the cap"
        );
        assert!(
            !over_total(MAX_TOTAL_BYTES - 10, 10, MAX_TOTAL_BYTES),
            "exactly at the cap, in two files"
        );
    }

    #[test]
    fn a_total_near_the_largest_u64_is_over_and_does_not_overflow() {
        assert!(over_total(u64::MAX, 1, MAX_TOTAL_BYTES));
        assert!(over_total(u64::MAX, 0, MAX_TOTAL_BYTES));
        assert!(over_total(u64::MAX - 2, usize::MAX, MAX_TOTAL_BYTES));
    }
}
