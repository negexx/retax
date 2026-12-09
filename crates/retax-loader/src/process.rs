//! Puts a program into memory and runs it. `load` checks the program, lays it out, resolves its imports, sets up its
//! per-thread data, protects its pages and registers its exception table. Nothing from the program runs in `load`.
//! `Loaded::run` then forwards the thread events, runs the process-start routines, calls the entry point and runs the
//! stop routines.

use std::ffi::c_void;
use std::mem::{size_of, transmute};
use std::path::Path;
use std::ptr::{null_mut, with_exposed_provenance, with_exposed_provenance_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use retax_pe::PeFile;
use windows_sys::Win32::System::Diagnostics::Debug::{
    IMAGE_RUNTIME_FUNCTION_ENTRY, RtlAddFunctionTable, SEM_FAILCRITICALERRORS,
    SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

use crate::checks::{check_supported, entry_rva};
use crate::error::LoadError;
use crate::image::{Protection, exception_table, layout, protection_plan, relocate};
use crate::imports::{StandIn, resolve_imports, system_resolver, write_slots};
use crate::memory::Reservation;
use crate::threads::{TlsRoutine, forward_thread_events, load_helper, run_stop_routines};
use crate::tls::tls_plan;

/// The program's entry point: a function with no arguments that returns a `u32`.
type Entry = unsafe extern "system" fn() -> u32;

/// The protections that make a page executable. A routine or the entry point must start in one of them.
const EXECUTABLE: [u32; 3] = [PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE];

/// Set when a program is loaded. A process holds one program, because thread events and per-thread data are shared by
/// the whole process. `load` sets it last, so a refused load never sets it.
static LOADED: AtomicBool = AtomicBool::new(false);

/// A program in memory, ready to run. Nothing from it has run yet. Its memory is never freed.
#[derive(Debug)]
pub struct Loaded {
    base: usize,
    entry_rva: u32,
    routines: Vec<u32>,
}

/// What `write_image` leaves for `load`: the exception table to register, and the thread routines to forward.
struct Written {
    exceptions: Option<(u32, u32)>,
    routines: Vec<u32>,
}

/// Loads `program` into this process, with `stand_ins` answering the imports that name them. If the program has
/// per-thread data, its helper DLL is written into `helper_folder`. Nothing from the program runs. A process holds one
/// program, so a second successful load is refused.
///
/// # Errors
///
/// Returns `Parse` if the bytes are not a supported PE image. Returns `Refused` for a program the loader does not
/// support, and for an entry point or thread routine that is not in executable memory. Returns `OutOfBounds` for a
/// table or address outside the program's memory, `MissingImports` listing each unresolved import, and `Windows` or
/// `Helper` when Windows refuses a memory, module or table call. A refused load does not claim the process.
pub fn load(
    program: &[u8],
    stand_ins: &[StandIn],
    helper_folder: &Path,
) -> Result<Loaded, LoadError> {
    let pe = retax_pe::parse(program).map_err(LoadError::Parse)?;
    check_supported(&pe)?;
    let entry = entry_rva(&pe)?;
    let plan = protection_plan(&pe)?;
    check_executable(&plan, entry, "the entry point")?;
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
        register_exception_table(base, rva, count)?;
    }
    claim()?;
    Ok(Loaded {
        base,
        entry_rva: entry,
        routines: written.routines,
    })
}

impl Loaded {
    /// Runs the program. Its thread routines are forwarded, and each gets the process-start call. Then the entry point
    /// is called, and the stop routines run. Returns what the entry point returns, or `u32::MAX` if the thread routines
    /// could not be forwarded, in which case nothing runs.
    #[must_use]
    pub fn run(self) -> u32 {
        let Some((routines, entry)) = self.pointers() else {
            return u32::MAX;
        };
        // SAFETY: each routine's RVA was checked by `load` to lie in executable memory of this image, and the image is
        // never unmapped. Forwarding the program's thread events is what `run` was asked to do. The loader cannot check
        // that the program's routines meet the contract of `forward_thread_events`, so running them is what the caller
        // asked for.
        let forwarded = unsafe { forward_thread_events(self.base, routines.clone()) };
        if forwarded.is_err() {
            return u32::MAX;
        }
        let module = with_exposed_provenance_mut::<c_void>(self.base);
        for &routine in &routines {
            // SAFETY: the routine is the executable address that is checked above, in an image that stays mapped.
            // Calling it with DLL_PROCESS_ATTACH is the process-start call that the program's routines expect.
            unsafe { routine(module, DLL_PROCESS_ATTACH, null_mut()) };
        }
        // SAFETY: the entry point's RVA was checked by `entry_rva` to lie inside the image, and by `load` to lie in
        // executable memory of it. The image stays mapped. Calling the entry point is what `run` was asked to do.
        let result = unsafe { entry() };
        let _stopped = run_stop_routines();
        result
    }

    /// The thread routines and the entry point as function pointers. Each address is `base` plus an RVA that `load`
    /// checked, so `None` is never reached for a program that `load` returned.
    fn pointers(&self) -> Option<(Vec<TlsRoutine>, Entry)> {
        let routines = self
            .routines
            .iter()
            .map(|&rva| {
                let address = self.code_address(rva)?;
                // SAFETY: `address` is the RVA of a thread routine that `load` checked to lie in executable memory of
                // this image, and the image is never unmapped. A thin pointer and a function pointer have the same
                // size, and the pointer keeps the image base's exposed provenance, so the transmute yields a callable
                // pointer.
                Some(unsafe {
                    transmute::<*const (), TlsRoutine>(with_exposed_provenance(address))
                })
            })
            .collect::<Option<Vec<TlsRoutine>>>()?;
        let entry_address = self.code_address(self.entry_rva)?;
        // SAFETY: `entry_address` is the entry point, which `entry_rva` checked to lie inside the image and `load`
        // checked to lie in executable memory of it. The image is never unmapped. A thin pointer and a function pointer
        // have the same size, and the pointer keeps the image base's exposed provenance, so the transmute yields a
        // callable pointer.
        let entry =
            unsafe { transmute::<*const (), Entry>(with_exposed_provenance(entry_address)) };
        Some((routines, entry))
    }

    /// The address of `rva` in the image, or `None` if it does not fit in an address.
    fn code_address(&self, rva: u32) -> Option<usize> {
        self.base.checked_add(usize::try_from(rva).ok()?)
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
    if let Some(tls) = tls_plan(pe, image)? {
        for &rva in &tls.callback_rvas {
            check_executable(plan, rva, "the thread routine")?;
        }
        let helper = load_helper(helper_folder, &tls.template, tls.characteristics)?;
        write_u32(image, tls.index_rva, helper.slot())?;
        routines = tls.callback_rvas;
    }
    let exceptions = exception_table(pe, image)?;
    Ok(Written {
        exceptions,
        routines,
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

/// Claims the process for the program that `load` is finishing. Returns `Refused` if a program has already claimed it.
fn claim() -> Result<(), LoadError> {
    LOADED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| ())
        .map_err(|_| {
            LoadError::Refused("a program has already been loaded in this process".to_string())
        })
}

#[cfg(test)]
mod tests {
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
}
