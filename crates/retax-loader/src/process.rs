//! Puts a program into memory and runs it. `load` checks the program, lays it out, resolves its imports, sets up its
//! per-thread data, protects its pages and registers its exception table. Nothing from the program runs in `load`.
//! `Loaded::run` then forwards the thread events, runs the process-start routines, calls the entry point and runs the
//! stop routines.

use std::ffi::c_void;
use std::mem::{size_of, transmute};
use std::path::Path;
use std::ptr::{null_mut, with_exposed_provenance, with_exposed_provenance_mut};
use std::sync::atomic::{AtomicU8, Ordering};

use retax_pe::PeFile;
use windows_sys::Win32::System::Diagnostics::Debug::{
    IMAGE_RUNTIME_FUNCTION_ENTRY, RtlAddFunctionTable, SEM_FAILCRITICALERRORS,
    SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

use crate::checks::{check_supported, entry_rva};
use crate::error::LoadError;
use crate::image::{
    Protection, check_table_readable, exception_table, layout, protection_plan, relocate,
};
use crate::imports::{StandIn, resolve_imports, shares_a_slot, system_resolver, write_slots};
use crate::memory::Reservation;
use crate::threads::{
    HelperTls, TlsRoutine, forward_thread_events, load_helper, run_stop_routines,
    thread_events_open,
};
use crate::tls::tls_plan;

/// The program's entry point: a function with no arguments that returns a `u32`.
type Entry = unsafe extern "system" fn() -> u32;

/// The protections that make a page executable. A routine or the entry point must start in one of them.
const EXECUTABLE: [u32; 3] = [PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE];

/// The process's claim, in one of three states. A process holds one program, because thread events and per-thread data
/// are shared by the whole process. `load` takes the claim before it does anything else, so a load that finds the process
/// taken is refused before it reserves memory or writes a helper DLL. Only `Claim` changes this.
static CLAIM: AtomicU8 = AtomicU8::new(IDLE);

/// No program is loaded, and no load is working.
const IDLE: u8 = 0;

/// A load has the claim and is working. A second load is refused.
const LOADING: u8 = 1;

/// A program is loaded, and its claim is kept for the rest of the process.
const LOADED: u8 = 2;

/// The claim that `load` holds while it works. Dropping it returns the process to idle, so every early return from `load`
/// gives the process back. `finish` keeps the claim for the program that `load` has made.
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

    /// Keeps the claim for the program that `load` has made. Dropping the claim after this does not return the process to
    /// idle.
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

/// A program in memory, ready to run. Nothing from it has run yet. Its memory is never freed.
#[derive(Debug)]
pub struct Loaded {
    base: usize,
    entry_rva: u32,
    routines: Vec<u32>,
}

/// What `write_image` leaves for `load`: the exception table to register, the thread routines to forward, and the
/// helper DLL that gives the program its per-thread data, if it has any. Dropping the helper unloads the DLL, so `load`
/// keeps it only once the load has succeeded.
struct Written {
    exceptions: Option<(u32, u32)>,
    routines: Vec<u32>,
    helper: Option<HelperTls>,
}

/// Loads `program` into this process, with `stand_ins` answering the imports that name them. If the program has
/// per-thread data, its helper DLL is written into `helper_folder`. Nothing from the program runs. A process holds one
/// program. The load takes the process first, so a load that starts while another is working, or after one has
/// succeeded, is refused before it reserves memory or writes a helper DLL. A load that fails gives the process back,
/// and unloads its helper DLL, so a later load can succeed.
///
/// # Errors
///
/// Returns `Refused` if a program has already been loaded in this process, or another load is working. Returns `Parse`
/// if the bytes are not a supported PE image. Returns `Refused` for a program the loader does not support, for an entry
/// point or thread routine that is not in executable memory, and for an exception table in memory that cannot be read.
/// Returns `OutOfBounds` for a table or address outside the program's memory, `MissingImports` listing each unresolved
/// import, and `Windows` or `Helper` when Windows refuses a memory, module or table call. A load that fails gives the
/// process back.
pub fn load(
    program: &[u8],
    stand_ins: &[StandIn],
    helper_folder: &Path,
) -> Result<Loaded, LoadError> {
    let claim = Claim::take()?;
    let pe = retax_pe::parse(program).map_err(LoadError::Parse)?;
    check_supported(&pe)?;
    let entry = entry_rva(&pe)?;
    let plan = protection_plan(&pe)?;
    check_executable(&plan, entry, "the entry point")?;
    // The table's location is in the data directory, so it is checked before any memory is reserved or the helper DLL
    // is written.
    check_table_readable(&pe, &plan)?;
    let size = usize::try_from(pe.size_of_image).map_err(|_| LoadError::OutOfBounds("image"))?;
    let mut reservation = Reservation::new(size)?;
    let written = write_image(
        &pe,
        program,
        stand_ins,
        helper_folder,
        &plan,
        reservation.address(),
        reservation.bytes_mut(),
    )?;
    let base = reservation.protect(&plan)?;
    if let Some((rva, count)) = written.exceptions {
        // If Windows refuses the table, this returns with the image still in memory, because `protect` has kept it. The
        // helper DLL is unloaded, because `written` drops, and the claim is released, so a later load can succeed.
        register_exception_table(base, rva, count)?;
    }
    claim.finish();
    // The program can run from here on, so its helper DLL stays loaded for the rest of the process.
    if let Some(helper) = written.helper {
        helper.keep();
    }
    Ok(Loaded {
        base,
        entry_rva: entry,
        routines: written.routines,
    })
}

impl Loaded {
    /// Runs the program. Its thread routines are forwarded, and each gets the process-start call. Thread events open
    /// once those calls have returned. Then the entry point is called, and the stop routines run. Returns what the
    /// entry point returns.
    ///
    /// # Errors
    ///
    /// Returns the error from forwarding the thread events if it is refused, and then nothing runs. Returns
    /// `OutOfBounds` if an address of the program's code does not fit in an address, which `load` rules out.
    ///
    /// # Safety
    ///
    /// The program's code runs in this process, with the user's full rights, and it may do anything. That includes
    /// corrupting this process, which the loader cannot prevent. The loader checks only that the program's thread
    /// routines and its entry point lie in executable memory of the loaded image. It cannot check what their code does,
    /// or whether their code meets the contract of `forward_thread_events`. Call this only in a process that can be
    /// lost, such as a child process that exists to run the program.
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
        let (routines, entry) = self.pointers()?;
        // SAFETY: the caller of `run` has promised that the program's routines meet the contract of
        // `forward_thread_events` (see `# Safety`). `self` can only be made by `load`, which checked each routine's address to
        // lie in executable memory of this image, and the image is never unmapped.
        unsafe { forward_thread_events(self.base, routines.clone()) }?;
        let module = with_exposed_provenance_mut::<c_void>(self.base);
        for &routine in &routines {
            // SAFETY: the routine's address is the image base plus an RVA that `load` checked to lie in executable memory
            // of this image, and the image is never unmapped. The caller of `run` has promised that the routine may run in
            // this process (see `# Safety`). Calling it with DLL_PROCESS_ATTACH is the process-start call that the program's
            // routines expect.
            unsafe { routine(module, DLL_PROCESS_ATTACH, null_mut()) };
        }
        // Thread starts and exits are forwarded from here on. Those that came during the process-start calls were dropped,
        // so no routine sees a thread event until every process-start call has returned.
        thread_events_open();
        // SAFETY: the entry point's address is the image base plus an RVA that `entry_rva` checked to lie inside the image,
        // and that `load` checked to lie in executable memory of it. The image stays mapped. The caller of `run` has
        // promised that the program may run in this process (see `# Safety`).
        let result = unsafe { entry() };
        let _stopped = run_stop_routines();
        Ok(result)
    }

    /// The thread routines and the entry point as function pointers. Each address is `base` plus an RVA that `load`
    /// checked.
    ///
    /// # Errors
    ///
    /// Returns `OutOfBounds` if one of the addresses does not fit in an address, which `load` rules out.
    fn pointers(&self) -> Result<(Vec<TlsRoutine>, Entry), LoadError> {
        let routines = self
            .routines
            .iter()
            .map(|&rva| -> Result<TlsRoutine, LoadError> {
                let address = self.code_address(rva)?;
                // SAFETY: `address` is the address of a thread routine, the image base plus an RVA that `load` checked to
                // lie in executable memory of this image, and the image is never unmapped. A thin pointer and a function
                // pointer have the same size, and the pointer keeps the image base's exposed provenance, so the transmute
                // yields a callable pointer.
                Ok(unsafe { transmute::<*const (), TlsRoutine>(with_exposed_provenance(address)) })
            })
            .collect::<Result<Vec<TlsRoutine>, LoadError>>()?;
        let entry_address = self.code_address(self.entry_rva)?;
        // SAFETY: `entry_address` is the entry point's address, the image base plus an RVA that `entry_rva` checked to lie
        // inside the image and `load` checked to lie in executable memory of it. The image is never unmapped. A thin
        // pointer and a function pointer have the same size, and the pointer keeps the image base's exposed provenance, so
        // the transmute yields a callable pointer.
        let entry =
            unsafe { transmute::<*const (), Entry>(with_exposed_provenance(entry_address)) };
        Ok((routines, entry))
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

/// Stops Windows from showing an error dialog for this process, so that a crash ends the process at once rather than
/// waiting for a user to dismiss a box.
pub fn quiet_crash_dialogs() {
    let mode = SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX;
    // SAFETY: SetErrorMode takes a mode value and changes only this process's error mode. It takes no pointers, and the
    // previous mode is not needed.
    let _previous = unsafe { SetErrorMode(mode) };
}

/// The image steps of `load`: it lays the program out, applies its relocations, writes its import slots and sets up its
/// per-thread data. The exception table is read last, after the final write, so that it is checked against the bytes
/// that Windows will read.
fn write_image(
    pe: &PeFile,
    program: &[u8],
    stand_ins: &[StandIn],
    helper_folder: &Path,
    plan: &[Protection],
    base: usize,
    image: &mut [u8],
) -> Result<Written, LoadError> {
    layout(pe, program, image)?;
    relocate(pe, image, base as u64)?;
    let slots = resolve_imports(pe, stand_ins, system_resolver())?;
    write_slots(image, &slots)?;
    let mut routines = Vec::new();
    let mut helper = None;
    if let Some(tls) = tls_plan(pe, image)? {
        // The index is written after the helper DLL is loaded. An index over an import slot would overwrite part of
        // the slot's address, so it is refused here, before a helper DLL is written.
        if shares_a_slot(&slots, tls.index_rva, size_of::<u32>()) {
            return Err(LoadError::Refused(
                "the per-thread index overlaps an import slot".to_string(),
            ));
        }
        for &rva in &tls.callback_rvas {
            check_executable(plan, rva, "the thread routine")?;
        }
        let loaded = load_helper(helper_folder, &tls.template, tls.characteristics)?;
        write_u32(image, tls.index_rva, loaded.slot())?;
        helper = Some(loaded);
        routines = tls.callback_rvas;
    }
    let exceptions = exception_table(pe, image)?;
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

/// Registers the program's exception table with Windows, so that unwinding can find each function's unwind info.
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
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE};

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
}
