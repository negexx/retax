//! Puts a program and the DLLs beside it into memory and runs it. `load_with_libraries` finds and checks every module,
//! resolves every import, reserves every module, lays each out, sets up its per-thread data, and only then protects the
//! pages and registers the exception tables. Nothing from the program or a DLL runs in `load_with_libraries`. `load` is
//! the same for a program with no DLLs. `Loaded::run` then starts the DLLs, runs the program's process-start routines,
//! opens the thread events, calls the program's entry point and runs the stop routines of every module.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, transmute};
use std::path::Path;
use std::ptr::{
    copy_nonoverlapping, null_mut, with_exposed_provenance, with_exposed_provenance_mut,
};
use std::sync::atomic::{AtomicU8, Ordering};

use retax_pe::{PeFile, parse};
use windows_sys::Win32::System::Diagnostics::Debug::{
    IMAGE_RUNTIME_FUNCTION_ENTRY, RtlAddFunctionTable, SEM_FAILCRITICALERRORS,
    SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

use crate::checks::{check_supported, entry_rva, is_forwarder, library_entry_rva};
use crate::error::{LoadError, combine};
use crate::image::{
    Protection, check_table_readable, exception_table, is_readable, layout, protection_plan,
    relocate,
};
use crate::imports::{
    PendingSlot, Slot, StandIn, Target, resolve_set, shares_a_slot, system_resolver, write_slots,
};
use crate::memory::Reservation;
use crate::missing::{self, LoadOptions, StubBlock};
use crate::modules::{FindLibrary, MAX_TOTAL_BYTES, Module, find_modules};
use crate::threads::{
    DllEntry, HelperTls, ModuleRoutines, TlsRoutine, check_slot_zero, forward_modules, load_helper,
    mark_started, run_stop_routines, thread_events_open,
};
use crate::tls::tls_plan;

/// The program's entry point: a function with no arguments that returns a `u32`.
type Entry = unsafe extern "system" fn() -> u32;

/// The size of retax's reserved block. Windows passes a non-null pointer as the reserved argument of the start routine of
/// a DLL that a program imports. retax passes a block of its own, which the plan sizes as an x64 `CONTEXT`.
const RESERVED_BLOCK_SIZE: usize = 1232;

/// The block that stands for that reserved argument, aligned as an x64 `CONTEXT` is. retax only hands out its address:
/// the bytes are for the DLLs, which may read and write them.
#[repr(C, align(16))]
struct ReservedBlock([u8; RESERVED_BLOCK_SIZE]);

/// The protections that make a page executable. A routine or the entry point must start in one of them.
const EXECUTABLE: [u32; 3] = [PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE];

/// The process's claim, in one of three states. A process holds one program, because thread events and per-thread data
/// are shared by the whole process. `load_with_libraries` takes the claim before it does anything else, so a load that
/// finds the process taken is refused before it reserves memory or writes a helper DLL. Only `Claim` changes this.
static CLAIM: AtomicU8 = AtomicU8::new(IDLE);

/// No program is loaded, and no load is working.
const IDLE: u8 = 0;

/// A load has the claim and is working. A second load is refused.
const LOADING: u8 = 1;

/// A program is loaded, and its claim is kept for the rest of the process.
const LOADED: u8 = 2;

/// The claim that `load_with_libraries` holds while it works. Dropping it returns the process to idle, so an early return
/// gives the process back. `finish` keeps the claim for the program that the load has made, or for a load that Windows
/// refused after it protected a module.
struct Claim;

impl Claim {
    /// Takes the claim for a load that is starting.
    ///
    /// # Errors
    ///
    /// Returns `Refused` if another load is working, or a program is loaded, in this process.
    fn take() -> Result<Self, LoadError> {
        CLAIM
            .compare_exchange(IDLE, LOADING, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| already_loaded())
    }

    /// Keeps the claim for the rest of the process. Dropping the claim after this does not return the process to idle.
    fn finish(self) {
        CLAIM.store(LOADED, Ordering::Release);
        std::mem::forget(self);
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        CLAIM.store(IDLE, Ordering::Release);
    }
}

/// A program and the DLLs beside it, in memory, ready to run. Nothing from them has run yet. Their memory is never freed.
#[derive(Debug)]
pub struct Loaded {
    /// Every module in start order: each DLL after the DLLs that it imports, and the program last.
    modules: Vec<LoadedModule>,
    /// The indices into `modules` of the DLLs, in the order they were found, which is the order in which Windows was seen
    /// to give a new thread's attach event.
    attach_order: Vec<usize>,
    /// The program's named exports, with what each name selects.
    program_exports: HashMap<String, NamedExport>,
    /// The program's `SizeOfImage`.
    program_size: u32,
}

/// One module that `load_with_libraries` mapped: the program, whose name is empty, or a DLL.
#[derive(Debug)]
struct LoadedModule {
    /// The import name as first written, escaped. It is empty for the program.
    name: String,
    base: usize,
    /// The entry point's RVA. The program always has one. A DLL has one unless its header says 0.
    entry_rva: Option<u32>,
    routines: Vec<u32>,
    /// The protections that the module's memory has.
    plan: Vec<Protection>,
}

/// What `write_image` leaves for `load_with_libraries`: the exception table to register, the thread routines to forward,
/// and the helper DLL that gives the module its per-thread data, if it has any. Dropping the helper unloads the DLL, so the
/// load keeps it only once the load has succeeded.
struct Written {
    exceptions: Option<(u32, u32)>,
    routines: Vec<u32>,
    helper: Option<HelperTls>,
}

/// What the checks of one module leave for the load: its protection plan, and its entry point, which the checks have found
/// to lie in executable memory.
struct Checked {
    plan: Vec<Protection>,
    entry: Option<u32>,
}

/// Loads `program` into this process, with `stand_ins` answering the imports that name them. It has no DLLs beside it, so
/// every library that it imports is answered by a stand-in or by Windows. This is `load_with_libraries` with a finder that
/// finds nothing, and it is refused and succeeds in the same way.
///
/// # Errors
///
/// The same as `load_with_libraries`, for a program with no DLLs.
pub fn load(
    program: &[u8],
    stand_ins: &[StandIn],
    helper_folder: &Path,
) -> Result<Loaded, LoadError> {
    load_with_libraries(program, stand_ins, &mut |_| Ok(None), helper_folder)
}

/// Loads `program`, and the DLLs that it imports from beside it, into this process. `find` gives a DLL's bytes by its import
/// name, `stand_ins` answers the imports of libraries that are not beside the program, and then Windows does. If a module
/// has per-thread data, its helper DLL is written into `helper_folder`. Nothing from any module runs. A process holds one
/// program with its DLLs. The load takes the process first, so a load that starts while another is working, or after one has
/// succeeded, is refused before it reserves memory or writes a helper DLL. A load that fails gives the process back, and
/// unloads its helper DLLs, so a later load can succeed, except that a load that Windows refuses after it has protected a
/// module keeps the process, so that a later load is refused.
///
/// The phases are: take the process; find the DLLs; check every module; resolve every import; return every problem found
/// so far, if there is one; reserve every module, so that every base is known; give each module its import addresses and
/// lay it out, which includes the checks that need the laid-out image; return every problem of those, if there is one;
/// protect every module and register every exception table; keep the helper DLLs. Until the protection starts, nothing is
/// protected, registered or run, and dropping the reservations and the helper DLLs gives everything back. Windows refusing
/// a protection or a table part-way leaves the modules before it mapped, as ADR 0003 records. The first module's
/// protection refused gives the process back, because nothing is protected yet. A refusal after that, of a later module's
/// protection or of any table, keeps the process: the load fails, its helper DLLs are unloaded, and a later load is
/// refused as after a success.
///
/// The problems are returned together: first those of finding the DLLs, then each module's first refusal from the checks
/// (a DLL's with its name in front), then each module's missing imports, then a refusal if the images are together over
/// 4 GiB. Then, if none of those, the problems of laying the images out, in start order. The program is last in start order.
///
/// # Errors
///
/// Returns `Refused` if a program has already been loaded in this process, or another load is working. Returns `Parse`
/// if the bytes are not a supported PE image, and the refusal of `check_supported` for a program that the loader does not
/// support, both before `find` is called. Then returns the problems above, as one error if there is one and as `Several` if
/// there are more. A DLL's problems are `InModule` with its import name. A problem is `Refused` for a DLL or a module the
/// loader does not support, for an entry point or thread routine that is not in executable memory, and for an exception
/// table or an unwind info in memory that cannot be read, `OutOfBounds` for a table or address outside a module's memory,
/// `MissingImports` listing each unresolved import, and `Windows` or `Helper` when Windows refuses a memory, module or
/// table call. A load that fails gives the process back, unless Windows refused a protection after the first module's or a
/// table.
pub fn load_with_libraries(
    program: &[u8],
    stand_ins: &[StandIn],
    find: &mut FindLibrary<'_>,
    helper_folder: &Path,
) -> Result<Loaded, LoadError> {
    load_with_options(
        program,
        stand_ins,
        find,
        helper_folder,
        LoadOptions::default(),
    )
}

/// `load_with_libraries`, with `options`. With `stop_on_missing`, an import that nothing answers, of the program or of a
/// DLL, from a library that is not beside the program, does not refuse the load: its slot gets a stand-in, which passes
/// the message that `missing_stand_ins` gives for it to that function when the program calls it. An import that a DLL
/// beside the program lacks is still refused. With `program_in_slot_zero`, the program is reserved at its preferred
/// base, and a program with per-thread data gets 0 as its index and no helper DLL, once `check_slot_zero` has found its
/// data in slot 0.
///
/// # Errors
///
/// The same as `load_with_libraries`, except that with `stop_on_missing` the imports that get a stand-in are not
/// `MissingImports`. With `program_in_slot_zero`, also returns `Refused` if the program's preferred base is not a multiple
/// of 64 KiB or is not free, and the refusals of `check_slot_zero`.
pub fn load_with_options(
    program: &[u8],
    stand_ins: &[StandIn],
    find: &mut FindLibrary<'_>,
    helper_folder: &Path,
    options: LoadOptions,
) -> Result<Loaded, LoadError> {
    let claim = Claim::take()?;
    let pe = parse(program).map_err(LoadError::Parse)?;
    check_supported(&pe)?;
    let mut set = find_modules(program, pe, find);
    let mut problems = std::mem::take(&mut set.problems);
    let (checked, check_problems) = check_modules(&set.modules);
    problems.extend(check_problems);
    let mut names = Vec::new();
    let stubbed = options.stop_on_missing.is_some().then_some(&mut names);
    let (pending, missing) = resolve_set(&set, stand_ins, stubbed, &mut system_resolver());
    problems.extend(missing);
    if images_over_total(set.modules.iter().map(|module| module.pe.size_of_image)) {
        problems.push(LoadError::Refused(
            "the images of the program and its DLLs together are over 4 GiB".to_string(),
        ));
    }
    combine(problems)?;
    // With no problem, every module passed its checks and has its slots, so the lists are as long as the modules.
    if checked.len() != set.modules.len() || pending.len() != set.modules.len() {
        return Err(LoadError::Refused(
            "the checks did not cover every module".to_string(),
        ));
    }

    // The program is last in start order. In slot-zero mode it alone must be at its preferred base, so it is reserved
    // before the stand-ins and the DLLs, which could otherwise take that address.
    let in_slot_zero = options
        .program_in_slot_zero
        .then(|| set.modules.len().saturating_sub(1));
    let program = in_slot_zero
        .and(set.modules.last())
        .map(reserve_at_preferred_base)
        .transpose()?;

    // The list of stand-ins is complete only when no problem was found, so their block is made from here on.
    let stubs = (!names.is_empty())
        .then(|| StubBlock::new(names.len()))
        .transpose()?;

    // Every module is reserved before any is written, so each one's address is known when the import slots are made.
    let mut reservations = reserve_modules(&set.modules, program)?;
    let bases: Vec<usize> = reservations.iter().map(Reservation::address).collect();

    // Each module is laid out, whatever happened to the ones before it, so that every problem of every image is reported.
    let mut written = Vec::with_capacity(set.modules.len());
    let mut problems = Vec::new();
    let work = set
        .modules
        .iter()
        .zip(&checked)
        .zip(&pending)
        .zip(&mut reservations)
        .enumerate();
    for (index, (((module, check), pending), reservation)) in work {
        let base = reservation.address();
        let outcome = make_slots(pending, &set.modules, &bases, stubs.as_ref()).and_then(|slots| {
            write_image(
                module,
                &slots,
                helper_folder,
                &check.plan,
                base,
                reservation.bytes_mut(),
                in_slot_zero == Some(index),
            )
        });
        match outcome {
            Ok(done) => written.push(done),
            Err(error) => problems.push(in_module(&module.name, error)),
        }
    }
    // A refusal here drops `written`, `reservations` and `stubs`: the helper DLLs are unloaded and the memory is
    // released.
    combine(problems)?;

    let mapped = match protect_and_register(&set.modules, &checked, written, reservations, stubs) {
        Ok(mapped) => mapped,
        Err((protected, error)) => return Err(refuse_late(claim, protected, error)),
    };
    claim.finish();
    // A stand-in can be called once the program runs, so what it reports is kept.
    if let Some(stop) = options.stop_on_missing {
        missing::set_table(names, stop);
    }
    // The program is last in start order.
    let (program_exports, program_size) =
        set.modules.last().map_or((HashMap::new(), 0), |program| {
            (named_exports(&program.pe), program.pe.size_of_image)
        });
    // The modules can run from here on, so their helper DLLs stay loaded for the rest of the process.
    let mut modules = Vec::with_capacity(mapped.len());
    for ((module, check), (base, done)) in set.modules.iter().zip(checked).zip(mapped) {
        if let Some(helper) = done.helper {
            helper.keep();
        }
        modules.push(LoadedModule {
            name: module.name.clone(),
            base,
            entry_rva: check.entry,
            routines: done.routines,
            plan: check.plan,
        });
    }
    Ok(Loaded {
        modules,
        attach_order: set.discovery,
        program_exports,
        program_size,
    })
}

/// What a name of the program's exports selects.
#[derive(Clone, Copy, Debug)]
enum NamedExport {
    /// A function at this RVA.
    Code(u32),
    /// A forwarder.
    Forwarder,
    /// A function slot whose RVA is 0, which points nowhere.
    Nowhere,
}

/// The named exports of `pe`. If two exports share a name, the first counts, and a real export wins over a name that
/// points nowhere.
fn named_exports(pe: &PeFile) -> HashMap<String, NamedExport> {
    let mut named = HashMap::new();
    for function in pe.exports.iter().flat_map(|table| &table.functions) {
        let export = if is_forwarder(pe, function.rva) {
            NamedExport::Forwarder
        } else {
            NamedExport::Code(function.rva)
        };
        for name in &function.names {
            named.entry(name.clone()).or_insert(export);
        }
    }
    for name in pe.exports.iter().flat_map(|table| &table.empty_names) {
        named.entry(name.clone()).or_insert(NamedExport::Nowhere);
    }
    named
}

/// Protects every module, registers every exception table, then protects the stand-ins. Gives each module's base with what
/// its layout left.
///
/// # Errors
///
/// Returns the refusal of Windows. A refusal of a module's protection or exception table has the module's name in front,
/// but a refusal of the stand-ins has none, since they belong to no module. The error comes with how many modules were
/// protected when it came, which is all of them for a refusal of the stand-ins. A protected module stays in memory,
/// because `protect` has kept it. The helper DLLs of the load are unloaded, because what was written drops, and the
/// memory of the stand-ins is released.
fn protect_and_register(
    modules: &[Module<'_>],
    checked: &[Checked],
    written: Vec<Written>,
    reservations: Vec<Reservation>,
    stubs: Option<StubBlock>,
) -> Result<Vec<(usize, Written)>, (usize, LoadError)> {
    let mut mapped = Vec::with_capacity(modules.len());
    let protecting = modules.iter().zip(checked).zip(written).zip(reservations);
    for (((module, check), done), reservation) in protecting {
        match reservation.protect(&check.plan) {
            Ok(base) => mapped.push((base, done)),
            Err(error) => return Err((mapped.len(), in_module(&module.name, error))),
        }
    }
    for (module, (base, done)) in modules.iter().zip(&mapped) {
        if let Some((rva, count)) = done.exceptions {
            // Every module is protected by now, so the count is all of them.
            register_exception_table(*base, rva, count)
                .map_err(|error| (mapped.len(), in_module(&module.name, error)))?;
        }
    }
    // The stand-ins are protected last. A load that fails before this drops `stubs`, which releases their memory, and a
    // refusal here releases it too, because a failed `protect` releases the reservation that it was given.
    if let Some(stubs) = stubs {
        stubs.protect().map_err(|error| (mapped.len(), error))?;
    }
    Ok(mapped)
}

/// Ends a load that Windows refused while it protected modules or registered tables, with `protected` modules protected
/// so far. A protected module stays in memory and may be registered with Windows, so a later load must not run in this
/// process: the claim is kept, as for a load that succeeded. If nothing is protected yet, dropping the claim gives the
/// process back. Gives `error` back.
fn refuse_late(claim: Claim, protected: usize, error: LoadError) -> LoadError {
    if protected > 0 {
        claim.finish();
    }
    error
}

/// `error`, with the name of the DLL `name` in front of each line, or unchanged for the program, whose name is empty.
fn in_module(name: &str, error: LoadError) -> LoadError {
    if name.is_empty() {
        error
    } else {
        LoadError::InModule {
            module: name.to_string(),
            error: Box::new(error),
        }
    }
}

/// Checks each module of `modules`, which are in start order with the program last. Gives what each module that passed
/// leaves for the load, and the first refusal of each module that did not, with a DLL's name in front.
fn check_modules(modules: &[Module<'_>]) -> (Vec<Checked>, Vec<LoadError>) {
    let program = modules.len().saturating_sub(1);
    let mut checked = Vec::with_capacity(modules.len());
    let mut problems = Vec::new();
    for (index, module) in modules.iter().enumerate() {
        match check_module(&module.pe, index == program) {
            Ok(done) => checked.push(done),
            Err(error) => problems.push(in_module(&module.name, error)),
        }
    }
    (checked, problems)
}

/// The checks of one module that need only its headers, in this order: its entry point lies in the image, its sections
/// have a protection plan, its entry point is in executable memory, and its exception table can be read. The program must
/// have an entry point, and a DLL need not.
///
/// # Errors
///
/// Returns the first refusal of `entry_rva` or `library_entry_rva`, `protection_plan`, `check_executable` and
/// `check_table_readable`.
fn check_module(pe: &PeFile, is_program: bool) -> Result<Checked, LoadError> {
    let entry = if is_program {
        Some(entry_rva(pe)?)
    } else {
        library_entry_rva(pe)?
    };
    let plan = protection_plan(pe)?;
    if let Some(rva) = entry {
        check_executable(&plan, rva, "the entry point")?;
    }
    // The table's location is in the data directory, so it is checked before any memory is reserved or a helper DLL is
    // written.
    check_table_readable(pe, &plan)?;
    Ok(Checked { plan, entry })
}

/// Whether images of these sizes, added together, are over `MAX_TOTAL_BYTES`. A sum that does not fit in a `u64` is over.
fn images_over_total(sizes: impl IntoIterator<Item = u32>) -> bool {
    let total = sizes
        .into_iter()
        .try_fold(0u64, |total, size| total.checked_add(u64::from(size)));
    total.is_none_or(|total| total > MAX_TOTAL_BYTES)
}

/// Reserves the memory of `module` at its preferred base, which its image is laid out for.
///
/// # Errors
///
/// Returns the refusal, with the module's name in front, for a size or a base that is not an address, or for the refusals
/// of `Reservation::at`.
fn reserve_at_preferred_base(module: &Module<'_>) -> Result<Reservation, LoadError> {
    let outside = |_| LoadError::OutOfBounds("image");
    let size = usize::try_from(module.pe.size_of_image).map_err(outside);
    let address = usize::try_from(module.pe.image_base).map_err(outside);
    size.and_then(|size| Reservation::at(address?, size))
        .map_err(|error| in_module(&module.name, error))
}

/// Reserves the memory of the modules in start order, each where Windows picks. `program` is the reservation of the last
/// module, made by `reserve_at_preferred_base` before the stand-ins, or `None` if no module is at its preferred base. The
/// last module is then not reserved again.
///
/// # Errors
///
/// Returns the first refusal, with a DLL's name in front: `OutOfBounds("image")` for a size that is not an address, and the
/// refusals of `Reservation::new`. The reservations made before it are released.
fn reserve_modules(
    modules: &[Module<'_>],
    program: Option<Reservation>,
) -> Result<Vec<Reservation>, LoadError> {
    let outside = |_| LoadError::OutOfBounds("image");
    let others = if program.is_some() {
        modules.len().saturating_sub(1)
    } else {
        modules.len()
    };
    let mut reservations = modules
        .iter()
        .take(others)
        .map(|module| {
            usize::try_from(module.pe.size_of_image)
                .map_err(outside)
                .and_then(Reservation::new)
                .map_err(|error| in_module(&module.name, error))
        })
        .collect::<Result<Vec<_>, _>>()?;
    reservations.extend(program);
    Ok(reservations)
}

/// Turns the targets of one module's imports into slots, now that every module has a base. The address of an export is its
/// module's base plus its RVA, and the RVA is checked against that module's `SizeOfImage` first.
///
/// # Errors
///
/// Returns `OutOfBounds("export")` for an export whose RVA is at or past the end of its module's image or whose address
/// does not fit, and `Refused` for a target that names a module that the load does not have, or a stand-in that `stubs`
/// does not have, which the code cannot make.
fn make_slots(
    pending: &[PendingSlot],
    modules: &[Module<'_>],
    bases: &[usize],
    stubs: Option<&StubBlock>,
) -> Result<Vec<Slot>, LoadError> {
    pending
        .iter()
        .map(|slot| {
            let address = match slot.target {
                Target::Address(address) => address,
                Target::Export { module, rva } => {
                    let exporter = modules.get(module).zip(bases.get(module)).ok_or_else(|| {
                        LoadError::Refused(
                            "an import resolved to a module that is not there".to_string(),
                        )
                    })?;
                    let (exporter, base) = exporter;
                    let outside = || LoadError::OutOfBounds("export");
                    if rva >= exporter.pe.size_of_image {
                        return Err(outside());
                    }
                    u64::try_from(*base)
                        .ok()
                        .and_then(|base| base.checked_add(u64::from(rva)))
                        .ok_or_else(outside)?
                }
                Target::Missing(index) => {
                    stubs
                        .and_then(|stubs| stubs.address(index))
                        .ok_or_else(|| {
                            LoadError::Refused("a missing function has no stand-in".to_string())
                        })?
                }
            };
            Ok(Slot {
                rva: slot.rva,
                address,
            })
        })
        .collect()
}

impl Loaded {
    /// Starts the DLLs, runs the program and stops them all. Returns what the program's entry point returns. In order:
    ///
    /// 1. Each DLL, after the DLLs that it imports: its thread routines get the process-start call, and then its entry
    ///    point does, if it has one. A DLL has started once its entry point has reported success.
    /// 2. The program's thread routines get the process-start call.
    /// 3. Thread events open, so that thread starts and exits reach the routines of every module from here on.
    /// 4. The program's entry point is called.
    /// 5. The stop routines run: the DLLs in reverse start order and then the program, each its thread routines and then
    ///    its entry point.
    ///
    /// A DLL whose entry point reports failure ends the run: the DLLs that started before it are stopped, the failing one
    /// is not called again, and neither a later DLL nor any code of the program runs. A routine that calls `ExitProcess`
    /// ends the process, and the modules that have started by then are stopped. The program counts as started before its
    /// own process-start calls. The run takes `self`, and a process loads one program, so it happens at most once.
    ///
    /// # Errors
    ///
    /// Returns `StartFailed` with the DLL's import name if a DLL's entry point reports failure. The process stays taken,
    /// so a later load is refused. Returns the error from forwarding the thread events if it is refused, and then nothing
    /// runs. Returns `OutOfBounds` if an address of a module's code does not fit in an address, which
    /// `load_with_libraries` rules out.
    ///
    /// # Safety
    ///
    /// The code of the program and of the DLLs beside it runs in this process, with the user's full rights, and it may do
    /// anything. That includes corrupting this process, which the loader cannot prevent. The loader checks only that the
    /// thread routines and the entry points of the program and of each DLL lie in executable memory of their own loaded
    /// image. It cannot check what their code does, or whether it meets what these calls need:
    ///
    /// - The thread routines of every module meet the contract of `forward_thread_events`.
    /// - The entry point of every DLL meets the same contract. Its reserved argument is null for a thread event, and the
    ///   address of a zeroed block of 1232 bytes that is never freed for the process-start call and the process detach.
    ///
    /// Call this only in a process that can be lost, such as a child process that exists to run the program.
    ///
    /// # Examples
    ///
    /// Calling `run` outside an `unsafe` block does not compile:
    ///
    /// ```compile_fail,E0133
    /// fn runs_without_unsafe(loaded: retax_loader::Loaded) -> Result<u32, retax_loader::LoadError> {
    ///     loaded.run()
    /// }
    /// ```
    pub unsafe fn run(self) -> Result<u32, LoadError> {
        let (dlls, program, entry) = self.pointers()?;
        let reserved = leak_reserved_block();
        let mut modules = dlls.clone();
        modules.push(program.clone());
        // SAFETY: the caller of `run` has promised that the routines and entry points of every module meet the contract
        // (see `# Safety`). `self` can only be made by `load_with_libraries`, which checked each of their addresses to lie
        // in executable memory of its image, and the images are never unmapped. `reserved` is the address of a leaked
        // block, so it stays valid for the rest of the process.
        unsafe { forward_modules(modules, self.attach_order, reserved) }?;
        for (index, (dll, routines)) in self.modules.iter().zip(&dlls).enumerate() {
            // SAFETY: as for `forward_modules` above. The DLLs that this one imports come before it, so they have started.
            if !unsafe { attach(routines, reserved) } {
                // Only the DLLs before this one are marked as started, so only they are stopped.
                let _stopped = run_stop_routines();
                return Err(LoadError::StartFailed(dll.name.clone()));
            }
            mark_started(index.saturating_add(1));
        }
        // The program counts as started before its own calls, so that a routine of it that calls `ExitProcess` in its
        // process-start call still gets its stop call.
        mark_started(self.modules.len());
        // SAFETY: as for `forward_modules` above. The program has no entry point among these routines, so there is no
        // result to look at.
        let _no_entry = unsafe { attach(&program, reserved) };
        // Thread starts and exits are forwarded from here on. Those that came during the process-start calls were dropped,
        // so no routine sees a thread event until every process-start call has returned.
        thread_events_open();
        // SAFETY: the entry point's address is the image base plus an RVA that `entry_rva` checked to lie inside the image,
        // and that `load_with_libraries` checked to lie in executable memory of it. The image stays mapped. The caller of `run` has
        // promised that the program may run in this process (see `# Safety`).
        let result = unsafe { entry() };
        let _stopped = run_stop_routines();
        Ok(result)
    }

    /// The routines of the DLLs in start order, those of the program, and the program's entry point, all as function
    /// pointers.
    ///
    /// # Errors
    ///
    /// Returns `OutOfBounds` if one of the addresses does not fit in an address, which `load_with_libraries` rules out.
    /// Returns `Refused` if there is no module, or the program has no entry point, which `load_with_libraries` rules out.
    fn pointers(&self) -> Result<(Vec<ModuleRoutines>, ModuleRoutines, Entry), LoadError> {
        let (program, dlls) = self
            .modules
            .split_last()
            .ok_or_else(|| LoadError::Refused("no program is loaded".to_string()))?;
        let dlls = dlls
            .iter()
            .map(|dll| dll.module_routines(dll.dll_entry()?))
            .collect::<Result<Vec<_>, LoadError>>()?;
        Ok((
            dlls,
            program.module_routines(None)?,
            program.program_entry()?,
        ))
    }

    /// The program's base and the DLLs' bases, each with the module's name, in start order: each DLL after the DLLs that it
    /// imports, and the program, whose name is empty, last. The names are the import names as first written, escaped. This
    /// is public so that tests can see where each module was mapped.
    #[must_use]
    pub fn module_bases(&self) -> Vec<(String, usize)> {
        self.modules
            .iter()
            .map(|module| (module.name.clone(), module.base))
            .collect()
    }

    /// The first `len` bytes of the program's export `name`, as they are in memory, or `None` if the program has no export
    /// of that name. The exports of the DLLs are not looked at.
    ///
    /// # Errors
    ///
    /// Returns `Refused` if no program is loaded, if the export is a forwarder or points nowhere, or if a byte of the range
    /// is in memory that cannot be read. Returns `OutOfBounds("export")` if the range does not end inside the program's
    /// image.
    pub fn read_program_export(
        &self,
        name: &str,
        len: usize,
    ) -> Result<Option<Vec<u8>>, LoadError> {
        let program = self
            .modules
            .last()
            .ok_or_else(|| LoadError::Refused("no program is loaded".to_string()))?;
        let Some(&found) = self.program_exports.get(name) else {
            return Ok(None);
        };
        let rva = match found {
            NamedExport::Code(rva) => rva,
            NamedExport::Forwarder => {
                return Err(LoadError::Refused(format!(
                    "the export {name} is a forwarder"
                )));
            }
            NamedExport::Nowhere => {
                return Err(LoadError::Refused(format!(
                    "the export {name} points nowhere"
                )));
            }
        };
        let outside = || LoadError::OutOfBounds("export");
        let start = u64::from(rva);
        let end = u64::try_from(len)
            .ok()
            .and_then(|len| start.checked_add(len))
            .filter(|&end| end <= u64::from(self.program_size))
            .ok_or_else(outside)?;
        if !is_readable(&program.plan, start, end) {
            return Err(LoadError::Refused(format!(
                "the export {name} is in memory that cannot be read"
            )));
        }
        let source = with_exposed_provenance::<u8>(program.code_address(rva)?);
        let mut bytes = vec![0; len];
        // SAFETY: the `len` bytes at `source` lie in ranges of the program's plan that allow a read (checked above), in an
        // image that `protect` has given those protections and keeps for the rest of the process. Nothing writes them
        // during the copy, because no code of a module runs before `run`, which takes `self`. `bytes` is a new buffer of
        // `len` bytes, so the two do not overlap, and a `u8` needs no alignment.
        unsafe { copy_nonoverlapping(source, bytes.as_mut_ptr(), len) };
        Ok(Some(bytes))
    }

    /// Whether `address` is in executable memory of the program's own image. The code of a DLL is not the program's.
    #[must_use]
    pub fn is_program_code(&self, address: usize) -> bool {
        self.modules.last().is_some_and(|program| {
            address
                .checked_sub(program.base)
                .and_then(|offset| u32::try_from(offset).ok())
                .is_some_and(|rva| check_executable(&program.plan, rva, "the address").is_ok())
        })
    }
}

impl LoadedModule {
    /// The module's thread routines as function pointers, with its handle and `entry`. Each address is `base` plus an RVA
    /// that `load_with_libraries` checked.
    ///
    /// # Errors
    ///
    /// Returns `OutOfBounds` if one of the addresses does not fit in an address, which `load_with_libraries` rules out.
    fn module_routines(&self, entry: Option<DllEntry>) -> Result<ModuleRoutines, LoadError> {
        let tls = self
            .routines
            .iter()
            .map(|&rva| -> Result<TlsRoutine, LoadError> {
                let address = self.code_address(rva)?;
                // SAFETY: `address` is the address of a thread routine, the image base plus an RVA that
                // `load_with_libraries` checked to lie in executable memory of this image, and the image is never unmapped.
                // A thin pointer and a function pointer have the same size, and the pointer keeps the image base's exposed
                // provenance, so the transmute yields a callable pointer.
                Ok(unsafe { transmute::<*const (), TlsRoutine>(with_exposed_provenance(address)) })
            })
            .collect::<Result<Vec<TlsRoutine>, LoadError>>()?;
        Ok(ModuleRoutines {
            module: self.base,
            tls,
            entry,
        })
    }

    /// A DLL's entry point as a function pointer, or `None` if the DLL has none.
    ///
    /// # Errors
    ///
    /// Returns `OutOfBounds` if its address does not fit in an address, which `load_with_libraries` rules out.
    fn dll_entry(&self) -> Result<Option<DllEntry>, LoadError> {
        let Some(rva) = self.entry_rva else {
            return Ok(None);
        };
        let address = self.code_address(rva)?;
        // SAFETY: `address` is the DLL's entry point, the image base plus an RVA that `library_entry_rva` checked to lie
        // inside the image and `load_with_libraries` checked to lie in executable memory of it. The image is never
        // unmapped. A thin pointer and a function pointer have the same size, and the pointer keeps the image base's
        // exposed provenance, so the transmute yields a callable pointer.
        let entry = unsafe { transmute::<*const (), DllEntry>(with_exposed_provenance(address)) };
        Ok(Some(entry))
    }

    /// The program's entry point as a function pointer.
    ///
    /// # Errors
    ///
    /// Returns `OutOfBounds` if its address does not fit in an address, which `load_with_libraries` rules out. Returns
    /// `Refused` if the module has no entry point, which a program always has.
    fn program_entry(&self) -> Result<Entry, LoadError> {
        let entry_rva = self
            .entry_rva
            .ok_or_else(|| LoadError::Refused("the program has no entry point".to_string()))?;
        let entry_address = self.code_address(entry_rva)?;
        // SAFETY: `entry_address` is the entry point's address, the image base plus an RVA that `entry_rva` checked to lie
        // inside the image and `load_with_libraries` checked to lie in executable memory of it. The image is never
        // unmapped. A thin pointer and a function pointer have the same size, and the pointer keeps the image base's
        // exposed provenance, so the transmute yields a callable pointer.
        let entry =
            unsafe { transmute::<*const (), Entry>(with_exposed_provenance(entry_address)) };
        Ok(entry)
    }

    /// The address of `rva` in the image.
    ///
    /// # Errors
    ///
    /// Returns `OutOfBounds("code address")` if the address does not fit in an address.
    fn code_address(&self, rva: u32) -> Result<usize, LoadError> {
        usize::try_from(rva)
            .ok()
            .and_then(|offset| self.base.checked_add(offset))
            .ok_or(LoadError::OutOfBounds("code address"))
    }
}

/// Leaks a zeroed `ReservedBlock` and gives its address.
fn leak_reserved_block() -> usize {
    let block = Box::leak(Box::new(ReservedBlock([0; RESERVED_BLOCK_SIZE])));
    std::ptr::from_mut(block).expose_provenance()
}

/// Makes the process-start calls of one module: its thread routines in order, then its entry point, if it has one. A
/// thread routine gets null as its reserved argument, and the entry point gets `reserved`. Gives false if the entry point
/// reported failure.
///
/// # Safety
///
/// Each thread routine of `module` must be sound to call with `(module, DLL_PROCESS_ATTACH, null)` on this thread, and
/// its entry point with `(module, DLL_PROCESS_ATTACH, reserved)`.
unsafe fn attach(module: &ModuleRoutines, reserved: usize) -> bool {
    let handle = with_exposed_provenance_mut::<c_void>(module.module);
    for &routine in &module.tls {
        // SAFETY: the routine is sound to call with these arguments on this thread (see `# Safety`).
        unsafe { routine(handle, DLL_PROCESS_ATTACH, null_mut()) };
    }
    let Some(entry) = module.entry else {
        return true;
    };
    let reserved = with_exposed_provenance_mut::<c_void>(reserved);
    // SAFETY: the entry point is sound to call with these arguments on this thread (see `# Safety`).
    let succeeded = unsafe { entry(handle, DLL_PROCESS_ATTACH, reserved) };
    succeeded != 0
}

/// Stops Windows from showing an error dialog for this process, so that a crash ends the process at once rather than
/// waiting for a user to dismiss a box.
pub fn quiet_crash_dialogs() {
    let mode = SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX;
    // SAFETY: SetErrorMode takes a mode value and changes only this process's error mode. It takes no pointers, and the
    // previous mode is not needed.
    let _previous = unsafe { SetErrorMode(mode) };
}

/// The image steps of `load_with_libraries` for one module: it lays the module out from its file, applies its relocations
/// for `base`, writes its import `slots` and sets up its per-thread data. With `slot_zero`, that data is in slot 0, so the
/// module gets 0 as its index and no helper DLL. The exception table is read last, after the final write, so that it is
/// checked against the bytes that Windows will read.
fn write_image(
    module: &Module<'_>,
    slots: &[Slot],
    helper_folder: &Path,
    plan: &[Protection],
    base: usize,
    image: &mut [u8],
    slot_zero: bool,
) -> Result<Written, LoadError> {
    let pe = &module.pe;
    layout(pe, &module.bytes, image)?;
    relocate(pe, image, base as u64)?;
    write_slots(image, slots)?;
    let mut routines = Vec::new();
    let mut helper = None;
    if let Some(tls) = tls_plan(pe, image)? {
        // The index is written after the helper DLL is loaded. An index over an import slot would overwrite part of
        // the slot's address, so it is refused here, before a helper DLL is written.
        if shares_a_slot(slots, tls.index_rva, size_of::<u32>()) {
            return Err(LoadError::Refused(
                "the per-thread index overlaps an import slot".to_string(),
            ));
        }
        for &rva in &tls.callback_rvas {
            check_executable(plan, rva, "the thread routine")?;
        }
        if slot_zero {
            check_slot_zero(&tls.template)?;
            write_u32(image, tls.index_rva, 0)?;
        } else {
            let loaded = load_helper(helper_folder, &tls.template, tls.characteristics)?;
            write_u32(image, tls.index_rva, loaded.slot())?;
            helper = Some(loaded);
        }
        routines = tls.callback_rvas;
    }
    let exceptions = exception_table(pe, image, plan)?;
    Ok(Written {
        exceptions,
        routines,
        helper,
    })
}

/// Refuses `rva` unless it lies in a range of `plan` whose protection is executable. `what` names it in the refusal.
fn check_executable(plan: &[Protection], rva: u32, what: &str) -> Result<(), LoadError> {
    let executable = plan.iter().any(|range| {
        EXECUTABLE.contains(&range.flags)
            && rva
                .checked_sub(range.rva)
                .is_some_and(|offset| offset < range.size)
    });
    if executable {
        Ok(())
    } else {
        Err(LoadError::Refused(format!(
            "{what} at {rva:#x} is not in executable memory"
        )))
    }
}

/// Writes `value` as a little-endian u32 at `rva` in `image`. Its four bytes must lie inside `image`.
fn write_u32(image: &mut [u8], rva: u32, value: u32) -> Result<(), LoadError> {
    let outside = || LoadError::OutOfBounds("per-thread index");
    let start = usize::try_from(rva).map_err(|_| outside())?;
    let end = start.checked_add(size_of::<u32>()).ok_or_else(outside)?;
    let target = image.get_mut(start..end).ok_or_else(outside)?;
    target.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

/// Registers a module's exception table with Windows, so that unwinding can find each function's unwind info.
/// The table was sorted and checked by `exception_table`, and the image stays mapped for the rest of the process.
///
/// # Errors
///
/// Returns `Windows` with `RtlAddFunctionTable` and the code 0 if Windows returns zero, which means it refused the
/// table.
fn register_exception_table(base: usize, rva: u32, count: u32) -> Result<(), LoadError> {
    let outside = || LoadError::OutOfBounds("exception table");
    let offset = usize::try_from(rva).map_err(|_| outside())?;
    let table_address = base.checked_add(offset).ok_or_else(outside)?;
    let table = with_exposed_provenance::<IMAGE_RUNTIME_FUNCTION_ENTRY>(table_address);
    // SAFETY: `table` points at `count` `RUNTIME_FUNCTION` entries inside the image, at an RVA that is a multiple of
    // four (checked by `exception_table`). Windows only reads them. They lie in the image's memory, which keeps the
    // protection that `protect` has just given its section and stays mapped for the rest of the process, because
    // Windows keeps the pointer. The base is the image's base, which the entries are relative to.
    let added = unsafe { RtlAddFunctionTable(table, count, base as u64) };
    if added == 0 {
        return Err(LoadError::Windows {
            call: "RtlAddFunctionTable",
            code: 0,
        });
    }
    Ok(())
}

/// The refusal for a load that finds the process taken. `Claim::take` gives it, so such a load reserves nothing and writes
/// no helper DLL.
fn already_loaded() -> LoadError {
    LoadError::Refused("a program has already been loaded in this process".to_string())
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        RtlLookupFunctionEntry, UNWIND_HISTORY_TABLE,
    };
    use windows_sys::Win32::System::Memory::{
        MEM_FREE, MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
    };

    use super::*;

    #[test]
    fn code_is_executable_only_inside_a_range_with_an_execute_flag() {
        let plan = [
            Protection {
                rva: 0,
                size: 0x1000,
                flags: PAGE_READONLY,
            },
            Protection {
                rva: 0x1000,
                size: 0x1000,
                flags: PAGE_EXECUTE_READ,
            },
            Protection {
                rva: 0x2000,
                size: 0x1000,
                flags: PAGE_READWRITE,
            },
        ];
        for rva in [0x1000, 0x1FFF] {
            assert_eq!(
                check_executable(&plan, rva, "the entry point"),
                Ok(()),
                "RVA {rva:#x} is in executable memory"
            );
        }
        for rva in [0x0, 0x800, 0x2000, 0x2FFF, 0x3000] {
            assert_eq!(
                check_executable(&plan, rva, "the entry point"),
                Err(LoadError::Refused(format!(
                    "the entry point at {rva:#x} is not in executable memory"
                ))),
                "RVA {rva:#x} is not in executable memory"
            );
        }
    }

    #[test]
    fn a_refusal_keeps_the_claim_only_once_a_module_is_protected() {
        // No other unit test in this crate touches the process's claim, so this test may take it.
        let error = || LoadError::Windows {
            call: "VirtualProtect",
            code: 5,
        };
        let claim = Claim::take().expect("the process is idle");
        assert_eq!(refuse_late(claim, 0, error()), error());
        assert_eq!(
            CLAIM.load(Ordering::Acquire),
            IDLE,
            "nothing was protected, so the process is given back"
        );

        let claim = Claim::take().expect("the claim was given back");
        assert_eq!(refuse_late(claim, 1, error()), error());
        assert_eq!(
            CLAIM.load(Ordering::Acquire),
            LOADED,
            "a module was protected, so a later load is refused"
        );
        assert_eq!(Claim::take().err(), Some(already_loaded()));
        CLAIM.store(IDLE, Ordering::Release);
    }

    #[test]
    fn images_are_over_the_total_only_past_4_gib() {
        let gib = 1u32 << 30;
        assert!(!images_over_total([]), "no image");
        assert!(!images_over_total([gib; 4]), "exactly 4 GiB");
        assert!(images_over_total([gib, gib, gib, gib, 1]), "one byte over");
        assert!(images_over_total([gib; 5]), "5 GiB");
        assert!(
            images_over_total(std::iter::repeat_n(u32::MAX, 3)),
            "three images of nearly 4 GiB"
        );
    }

    #[test]
    fn an_import_that_resolved_to_a_module_that_is_not_there_is_refused() {
        let pending = [PendingSlot {
            rva: 0x2000,
            target: Target::Export {
                module: 3,
                rva: 0x1000,
            },
        }];
        assert_eq!(
            make_slots(&pending, &[], &[0x1000], None),
            Err(LoadError::Refused(
                "an import resolved to a module that is not there".to_string()
            ))
        );
    }

    /// A module with no sections or tables whose image is `size_of_image` bytes long.
    fn empty_module(size_of_image: u32) -> Module<'static> {
        Module {
            name: "a.dll".to_string(),
            bytes: std::borrow::Cow::Borrowed(&[]),
            pe: PeFile {
                machine: 0x8664,
                characteristics: 0x2022,
                image_base: 0x1_8000_0000,
                entry_point_rva: 0,
                section_alignment: 0x1000,
                file_alignment: 0x200,
                size_of_image,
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
    fn an_export_is_the_base_of_its_module_plus_its_rva_and_must_lie_in_that_image() {
        let modules = [empty_module(0x3000), empty_module(0x2000)];
        let bases = [0x1_0000_0000, 0x2_0000_0000];
        let slot = |module, rva| {
            [PendingSlot {
                rva: 0x2000,
                target: Target::Export { module, rva },
            }]
        };
        // The base is the one of the module that exports, not of the first or of the importer.
        assert_eq!(
            make_slots(&slot(1, 0x1FFF), &modules, &bases, None),
            Ok(vec![Slot {
                rva: 0x2000,
                address: 0x2_0000_1FFF
            }])
        );
        // The same RVA is inside the first module's image and outside the second's.
        assert_eq!(
            make_slots(&slot(0, 0x2000), &modules, &bases, None),
            Ok(vec![Slot {
                rva: 0x2000,
                address: 0x1_0000_2000
            }])
        );
        assert_eq!(
            make_slots(&slot(1, 0x2000), &modules, &bases, None),
            Err(LoadError::OutOfBounds("export"))
        );
    }

    #[test]
    fn an_address_is_turned_into_a_slot_unchanged() {
        let pending = [PendingSlot {
            rva: 0x2000,
            target: Target::Address(0x1234),
        }];
        assert_eq!(
            make_slots(&pending, &[], &[], None),
            Ok(vec![Slot {
                rva: 0x2000,
                address: 0x1234
            }])
        );
    }

    #[test]
    fn a_missing_function_gets_the_address_of_its_own_stand_in() {
        let _reserving = crate::memory::RESERVING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stubs = StubBlock::new(2).expect("Windows reserves the block");
        let pending = |index| {
            [PendingSlot {
                rva: 0x2000,
                target: Target::Missing(index),
            }]
        };
        assert_eq!(
            make_slots(&pending(1), &[], &[], Some(&stubs)),
            Ok(vec![Slot {
                rva: 0x2000,
                address: stubs.address(1).expect("the block has a second stand-in")
            }])
        );
        // A target with no stand-in is refused, and no slot is left out.
        let refused = Err(LoadError::Refused(
            "a missing function has no stand-in".to_string(),
        ));
        assert_eq!(make_slots(&pending(2), &[], &[], Some(&stubs)), refused);
        assert_eq!(make_slots(&pending(0), &[], &[], None), refused);
    }

    #[test]
    fn an_entry_point_in_a_page_execute_section_is_accepted() {
        let plan = [Protection {
            rva: 0x1000,
            size: 0x1000,
            flags: PAGE_EXECUTE,
        }];
        assert_eq!(
            check_executable(&plan, 0x1000, "the entry point"),
            Ok(()),
            "PAGE_EXECUTE is executable"
        );
    }

    #[test]
    fn an_entry_point_in_a_page_execute_readwrite_section_is_accepted() {
        let plan = [Protection {
            rva: 0x1000,
            size: 0x1000,
            flags: PAGE_EXECUTE_READWRITE,
        }];
        assert_eq!(
            check_executable(&plan, 0x1000, "the entry point"),
            Ok(()),
            "PAGE_EXECUTE_READWRITE is executable"
        );
    }

    #[test]
    fn an_entry_point_in_a_read_only_or_read_write_section_is_refused() {
        for flags in [PAGE_READONLY, PAGE_READWRITE] {
            let plan = [Protection {
                rva: 0x1000,
                size: 0x1000,
                flags,
            }];
            assert_eq!(
                check_executable(&plan, 0x1000, "the entry point"),
                Err(LoadError::Refused(
                    "the entry point at 0x1000 is not in executable memory".to_string()
                )),
                "protection {flags:#x} is not executable"
            );
        }
    }

    #[test]
    fn a_registered_table_is_found_for_the_code_it_covers_and_nowhere_else() {
        let _reserving = crate::memory::RESERVING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut reservation = Reservation::new(0x1000).expect("Windows reserves a page");
        let base = reservation.address();
        let image = reservation.bytes_mut();
        // Two RUNTIME_FUNCTIONs at RVA 0x100, both with their unwind info at 0x30: begin 0x10 and end 0x20, then begin
        // 0x40 and end 0x50. Only the first is registered. The second is a decoy, which a count of two would make visible.
        let functions: Vec<u8> = [[0x10u32, 0x20, 0x30], [0x40, 0x50, 0x30]]
            .iter()
            .flatten()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        image[0x100..0x118].copy_from_slice(&functions);
        // The unwind info at 0x30: version 1, no flags, no prolog and no codes.
        image[0x30..0x34].copy_from_slice(&[1, 0, 0, 0]);
        register_exception_table(base, 0x100, 1).expect("Windows accepts the table");

        // The registered entry is found for its own code and nowhere else. The decoy's code is not found.
        for (rva, covered) in [
            (0x0F, false),
            (0x10, true),
            (0x1F, true),
            (0x20, false),
            (0x40, false),
            (0x4F, false),
        ] {
            let pc = base.checked_add(rva).expect("the address fits");
            let mut image_base = 0u64;
            let mut history = UNWIND_HISTORY_TABLE::default();
            // SAFETY: `pc` is an address in the reservation, which lives until the end of this test. `image_base` and
            // `history` are places that Windows may write, and they live until the call returns.
            let found =
                unsafe { RtlLookupFunctionEntry(pc as u64, &raw mut image_base, &raw mut history) };
            assert_eq!(!found.is_null(), covered, "the lookup at RVA {rva:#x}");
        }
        // Windows keeps the table registered, so the memory must outlive this test. It is kept, as a loaded program's is.
        std::mem::forget(reservation);
    }

    #[test]
    fn a_loaded_set_with_no_program_refuses_an_export_read_instead_of_having_none() {
        // `load_with_options` gives a `Loaded` only with the program as its last module, so this one is made by hand.
        let loaded = Loaded {
            modules: Vec::new(),
            attach_order: Vec::new(),
            program_exports: HashMap::new(),
            program_size: 0,
        };
        assert_eq!(
            loaded.read_program_export("__XMemAllocationHooks__", 16),
            Err(LoadError::Refused("no program is loaded".to_string()))
        );
    }

    /// The state that Windows gives the memory at `address`, which is `MEM_FREE` once it is released.
    fn state_at(address: usize) -> u32 {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `info` is the structure that `VirtualQuery` fills, and it lives until the call returns. The query reads
        // none of the bytes at `address`, so the address may be free.
        let written = unsafe {
            VirtualQuery(
                with_exposed_provenance(address),
                &raw mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        assert_ne!(written, 0, "VirtualQuery describes the address");
        info.State
    }

    #[test]
    fn a_refused_protection_after_the_stand_ins_are_made_frees_them() {
        let _reserving = crate::memory::RESERVING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stubs = StubBlock::new(1).expect("Windows reserves the block");
        let stand_in = stubs.address(0).expect("the block has a stand-in");
        let stand_in = usize::try_from(stand_in).expect("an address fits in usize");
        // The range runs past the image, so `protect` refuses it before any protection changes, and drops the reservation.
        let plan = vec![Protection {
            rva: 0,
            size: 0x2000,
            flags: PAGE_READONLY,
        }];
        let refused = protect_and_register(
            &[empty_module(0x1000)],
            &[Checked { plan, entry: None }],
            vec![Written {
                exceptions: None,
                routines: Vec::new(),
                helper: None,
            }],
            vec![Reservation::new(0x1000).expect("Windows reserves a page")],
            Some(stubs),
        );
        assert_eq!(
            refused.err(),
            Some((
                0,
                LoadError::InModule {
                    module: "a.dll".to_string(),
                    error: Box::new(LoadError::OutOfBounds("protection")),
                }
            ))
        );
        assert_eq!(state_at(stand_in), MEM_FREE, "the stand-ins are released");
    }
}
