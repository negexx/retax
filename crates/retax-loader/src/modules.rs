//! Finds the DLLs that a program imports, and puts the program and its DLLs in the order in which they start. A finder
//! that the caller supplies gives the bytes of each DLL by its import name. Nothing here reserves memory or calls Windows.
//!
//! Finding goes breadth first from the program, the way Windows maps modules. Ordering is a depth first walk, so every
//! DLL comes after the DLLs that it imports and the program comes last.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};

use retax_pe::{PeFile, parse};

use crate::checks::{check_library, check_supported};
use crate::error::{LoadError, combine};
use crate::imports::{escape_control, is_plain_library_name};

/// Gives the bytes of the library with the given import name. `Ok(None)` says that the library is not beside the program,
/// and `Err(reason)` says that it is refused. The loader calls it with a plain library name only, at most once for each
/// name, ignoring ASCII case.
pub type FindLibrary<'a> = dyn FnMut(&str) -> Result<Option<Vec<u8>>, String> + 'a;

/// The most modules in one run, which counts the program: the program and 255 DLLs.
pub const MAX_MODULES: usize = 256;

/// The program or one DLL.
pub(crate) struct Module<'a> {
    /// The import name, escaped with `escape_control`, as it was first written. It is empty for the program.
    pub(crate) name: String,
    #[expect(
        dead_code,
        reason = "used by write_image in step 10, which removes this attribute"
    )]
    pub(crate) bytes: Cow<'a, [u8]>,
    pub(crate) pe: PeFile,
}

/// What an import name stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Library {
    /// The module at this index of `ModuleSet::modules`.
    Beside(usize),
    /// The finder refused the file, or the file failed the parse or the checks. Its problem is in `problems`.
    Broken,
    /// The finder says that the file is not beside the program.
    Elsewhere,
}

/// The program, the DLLs that it needs, and what went wrong while looking for them.
pub(crate) struct ModuleSet<'a> {
    /// In start order: each DLL after the DLLs that it imports, and the program last.
    pub(crate) modules: Vec<Module<'a>>,
    /// Each import name, in lowercase, with what it stands for. A name that is not plain is not in it.
    #[expect(
        dead_code,
        reason = "used by resolve_module in step 9, which removes this attribute"
    )]
    pub(crate) libraries: HashMap<String, Library>,
    /// Each refusal found so far, in the order found.
    pub(crate) problems: Vec<LoadError>,
    /// The indices into `modules` of the DLLs, in the order they were found. Windows maps them in this order.
    pub(crate) discovery: Vec<usize>,
}

/// Finds every DLL that `program` imports, directly or through another DLL, by calling `find` once for each plain
/// import name, and puts the modules in start order. `program_pe` is the parse of `program`, which the caller has
/// checked. A name that is not plain is skipped, and is not asked for.
///
/// A refusal from the finder, a file that does not parse, a file that fails `check_library`, a count over
/// `MAX_MODULES` and a loop of DLLs that import each other are each added to `problems`. A loop does not stop the
/// order: its last link is left out, so every module still has a place.
pub(crate) fn find_modules<'a>(
    program: &'a [u8],
    program_pe: PeFile,
    find: &mut FindLibrary<'_>,
) -> ModuleSet<'a> {
    let mut found = Found {
        modules: vec![Module {
            name: String::new(),
            bytes: Cow::Borrowed(program),
            pe: program_pe,
        }],
        edges: vec![Vec::new()],
        libraries: HashMap::new(),
        problems: Vec::new(),
        full: false,
    };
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
    /// Whether the count over `MAX_MODULES` has been reported. After it, no new name is asked for.
    full: bool,
}

impl<'a> Found<'a> {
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

    /// Asks the finder for `name`, and checks what it gives.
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
            Ok(Some(bytes)) => match admit(bytes) {
                Ok(pe_and_bytes) => {
                    let (pe, bytes) = pe_and_bytes;
                    self.modules.push(Module {
                        name: escape_control(name),
                        bytes: Cow::Owned(bytes),
                        pe,
                    });
                    self.edges.push(Vec::new());
                    Library::Beside(self.modules.len().saturating_sub(1))
                }
                Err(error) => {
                    self.refuse(name, error);
                    Library::Broken
                }
            },
        }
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
/// import order. A module comes after everything it imports, so the program is last. An edge to a module on the path now
/// is a loop: it is added to `problems` and is not followed. Every module is reached from the program, so every module
/// has a place.
fn start_order(
    modules: &[Module<'_>],
    edges: &[Vec<usize>],
    problems: &mut Vec<LoadError>,
) -> Vec<usize> {
    let mut colours = vec![Colour::White; modules.len()];
    let mut order = Vec::with_capacity(modules.len());
    // The path of the walk: each module with the position of its next edge.
    let mut path: Vec<(usize, usize)> = vec![(0, 0)];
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
            Colour::Grey => problems.push(loop_error(modules, &path, target)),
            Colour::Black => {}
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
/// the DLLs that it imports. The names are the import names as first written, escaped with `escape_control`. A library
/// that the finder says is not beside the program is not listed. This is public so that tests can see how finding and
/// ordering work, without loading anything.
///
/// # Errors
///
/// Returns `Parse` if `program` is not a PE file that the parser accepts, and the refusal of `check_supported` if the
/// loader does not support it, both before the finder is called. Then returns every problem that finding the DLLs met,
/// as `combine` gives them: a refusal from the finder, a file that does not parse or is not a supported DLL, more
/// than `MAX_MODULES` modules, and DLLs that import each other in a loop.
pub fn module_names(program: &[u8], find: &mut FindLibrary<'_>) -> Result<Vec<String>, LoadError> {
    let set = checked_set(program, find)?;
    let names = set.modules.iter().map(|module| module.name.clone());
    // The program, which has no name, is last.
    Ok(names.take(set.modules.len().saturating_sub(1)).collect())
}

/// Like `module_names`, but in the order in which the DLLs were found: breadth first from the program, each DLL's imports
/// in file order. Windows maps the DLLs in this order, and gives a new thread's attach events in it. This is public only
/// for tests.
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
