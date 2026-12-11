//! Runs a program in a child process and reports how it ended.

use std::collections::HashMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitCode};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use retax_gpu::DeviceChoice;
use retax_loader::{
    HOST_LOAD_FAILED, LoadError, LoadOptions, Loaded, TlsPlan, end_now, host_exe,
    load_with_options, program_tls, quiet_crash_dialogs,
};
use retax_xmem::{AllocationHooks, HOOKS_EXPORT, HOOKS_LEN};

use crate::inspect::{MAX_FILE_LEN, TOO_LARGE};
use crate::stand_ins;
use crate::{CHILD_DLL, RunOptions, SOFTWARE_DEVICE, STOP_ON_MISSING};

/// The file in the run folder where the child records what it did.
const STATUS_FILE: &str = "status";

/// The host program in the run folder, which the child runs in.
const HOST_FILE: &str = "retax-host.exe";

/// The most of the status file that is read. The child writes two short lines, so a longer file is cut here.
const STATUS_LIMIT: u64 = 4096;

/// The exit code of a child that `stop_program` ended after it wrote the `stopped` line.
const STOP_EXIT: u8 = 4;

/// The exit code of a child that `stop_program` ended when it could not write the `stopped` line. It is
/// `STATUS_UNSUCCESSFUL`, an NTSTATUS exception code, so the parent reads the child as crashed.
const UNRECORDED_STOP: u32 = 0xC000_0001;

/// The status file of this child, which `child_steps` sets. `stop_program` writes its line through a copy of it.
static STOP_STATUS: OnceLock<File> = OnceLock::new();

/// Set by the first call of `stop_program`. A later call finds it set, and waits.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// The removal of the run folder is tried this many times, with `REMOVE_WAIT` between tries. A child's helper DLL can
/// stay mapped for a moment after the child exits.
const REMOVE_TRIES: u32 = 50;
const REMOVE_WAIT: Duration = Duration::from_millis(100);

// Why a library beside the program is refused. The loader prints a reason as given, so none holds a path.
const MORE_THAN_ONE: &str = "more than one file in the program's folder has this name";
const OWN_FILE: &str = "the name is the program's own file, which is a loop";
const NOT_A_FILE: &str = "what has this name in the program's folder is not a file";
const CANNOT_READ: &str = "cannot read the file";

/// The names in the program's folder, each with whether it is a regular file, or `None` if its type cannot be read.
type Listing = Vec<(String, Option<bool>)>;

/// A listing with its names indexed once, so that looking a name up does not read the whole listing.
struct IndexedListing {
    entries: Listing,
    /// Each name in ASCII lowercase, with the index in `entries` of the one entry that has it, or `None` if more than
    /// one entry has it.
    by_name: HashMap<String, Option<usize>>,
}

impl IndexedListing {
    fn new(entries: Listing) -> Self {
        let mut by_name = HashMap::with_capacity(entries.len());
        for (index, (name, _)) in entries.iter().enumerate() {
            by_name
                .entry(name.to_ascii_lowercase())
                .and_modify(|only| *only = None)
                .or_insert(Some(index));
        }
        Self { entries, by_name }
    }
}

/// How a program ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The program returned this value from its entry point.
    Returned(u32),
    /// The program ended on its own with this exit code, and did not crash.
    EndedItself(u32),
    /// The status file has a complete `stopped` line, which `stop_program` writes before it ends the child
    /// with `STOP_EXIT`.
    Stopped,
    /// The program crashed with this exception code.
    Crashed(u32),
    /// The child crashed with this exception code before it wrote `loaded`, so the program never started.
    ChildCrashed(u32),
    /// The program never started.
    NotLoaded,
}

/// Decides how a program ended, from the child's status file and its exit code.
///
/// A complete `stopped` line, which `stop_program` writes before it ends the child, makes the outcome `Stopped`,
/// whatever the exit code is and whether or not there is a `returned` line. The exit code is not always `STOP_EXIT`:
/// it is 0 when the entry thread returns before the stop ends the child. A `stopped` line that a newline does not
/// end does not count. The program can write to the status file too, so a line it wrote counts in the same way.
///
/// Otherwise, the first `returned N` line whose `N` is a u32 is the program's result, but only when the child exits
/// with 0. With any other exit code, a crash code makes the outcome `Crashed`, and any other code means the program
/// ended itself. A crash code is `0xC000_0000` or more (an NTSTATUS exception), or one of `0x8000_0001` to
/// `0x8000_0004` (a guard page, a misalignment, a breakpoint or a single step). A missing exit code is a crash
/// too. Only a line that a newline ends counts, since a status read that the cap cut short can end in the middle
/// of a line. Without a `returned` line, a `loaded` line means the program started and then ended, and its exit code
/// decides as above. With neither line, the program never started: a crash code makes the outcome `ChildCrashed`,
/// and any other code leaves it `NotLoaded`.
///
/// A `not started` line, which the child writes after `loaded` when running the program fails before its entry point,
/// such as a DLL's start routine that reports failure, makes the outcome `NotLoaded` too. The program can write to the
/// status file, so that line counts only with the child's exit code 3 and no `returned` line.
pub fn classify(status: &str, exit_code: Option<i32>) -> Outcome {
    let code = exit_code.map_or(u32::MAX, i32::cast_unsigned);
    // The text up to the last newline. A line that the cap cut short has no newline after it, so it is left out.
    let complete = status.rsplit_once('\n').map_or("", |(lines, _)| lines);
    if complete.lines().any(|line| line == "stopped") {
        return Outcome::Stopped;
    }
    let returned = complete
        .lines()
        .find_map(|line| line.strip_prefix("returned ")?.parse::<u32>().ok());
    if let (Some(0), Some(value)) = (exit_code, returned) {
        return Outcome::Returned(value);
    }
    if returned.is_none()
        && exit_code == Some(3)
        && complete.lines().any(|line| line == "not started")
    {
        return Outcome::NotLoaded;
    }
    if returned.is_none() && !complete.lines().any(|line| line == "loaded") {
        return if is_crash_code(code) {
            Outcome::ChildCrashed(code)
        } else {
            Outcome::NotLoaded
        };
    }
    if is_crash_code(code) {
        Outcome::Crashed(code)
    } else {
        Outcome::EndedItself(code)
    }
}

/// Whether an exit code is a crash: an NTSTATUS exception (`0xC000_0000` or more), or one of `0x8000_0001` to
/// `0x8000_0004`, which are the guard page, misalignment, breakpoint and single step.
fn is_crash_code(code: u32) -> bool {
    code >= 0xC000_0000 || (0x8000_0001..=0x8000_0004).contains(&code)
}

/// Why `retax run` ends before the child reports a result. `NotStarted` is a reason that the parent finds for the program.
/// It is printed, and then the program is reported as not started. `Error` is a failure of the run, printed as it is.
#[derive(Debug, PartialEq, Eq)]
enum Early {
    NotStarted(String),
    Error(String),
}

/// Runs `program` in a child process and reports how it ended. A program that is not a file, or that is in the temp
/// folder, is reported before any child starts.
pub fn run_parent(program: &Path, options: RunOptions) -> ExitCode {
    if !program.is_file() {
        eprintln!("error: program not found");
        return ExitCode::from(1);
    }
    if in_temp_folder(program) {
        eprintln!(
            "error: the program is in the temp folder, which retax uses for its own files; move it"
        );
        return ExitCode::from(1);
    }
    // The DLL is looked for before the run folder is made.
    match child_dll()
        .map_err(Early::Error)
        .and_then(|dll| run_in_folder(program, &dll, options))
    {
        Ok(outcome) => report(&outcome),
        Err(Early::NotStarted(reason)) => {
            eprintln!("error: {reason}");
            report(&Outcome::NotLoaded)
        }
        Err(Early::Error(message)) => {
            eprintln!("error: {message}");
            ExitCode::from(1)
        }
    }
}

/// The folder that holds `program`. A bare file name is in the working folder.
fn program_folder(program: &Path) -> &Path {
    match program.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Whether the program's folder is the temp folder, where retax makes its run folders. The two folders are
/// compared as canonical paths. If either one cannot be canonicalized, both are compared as given.
fn in_temp_folder(program: &Path) -> bool {
    let folder = program_folder(program);
    let temp = env::temp_dir();
    match (fs::canonicalize(folder), fs::canonicalize(&temp)) {
        (Ok(folder), Ok(temp)) => folder == temp,
        _ => folder == temp.as_path(),
    }
}

/// The DLL that holds the child's code, which is beside `retax.exe`. The path is not canonicalized, so it has no
/// `\\?\` prefix.
fn child_dll() -> Result<PathBuf, String> {
    let exe = env::current_exe().map_err(|err| format!("cannot start the program: {err}"))?;
    child_dll_beside(&exe)
}

/// The DLL beside `exe`, which is `retax.exe`. A DLL that is not there, or is not a file, is reported as missing. Any
/// other error of the check is reported with its cause.
fn child_dll_beside(exe: &Path) -> Result<PathBuf, String> {
    let dll = exe.with_file_name(CHILD_DLL);
    match fs::metadata(&dll) {
        Ok(metadata) if metadata.is_file() => Ok(dll),
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            Err(format!("cannot read {CHILD_DLL}: {err}"))
        }
        _ => Err(format!("{CHILD_DLL} is missing beside retax.exe")),
    }
}

/// Creates a run folder, runs the child in it, reads what the child recorded and removes the folder. The folder is
/// removed even when the child cannot start, so no run leaves one behind.
fn run_in_folder(program: &Path, dll: &Path, options: RunOptions) -> Result<Outcome, Early> {
    let folder = create_run_folder().map_err(Early::Error)?;
    let child = run_child_process(&folder, program, dll, options);
    let status = File::open(folder.join(STATUS_FILE)).map_or_default(read_status);
    let removed = remove_run_folder(&folder);
    let code = child?;
    if !removed {
        return Err(Early::Error("cannot remove the run folder".to_string()));
    }
    // A host that could not load the DLL ends before the child's code runs, so nothing says that the program loaded.
    if !status.lines().any(|line| line == "loaded")
        && code.map(i32::cast_unsigned) == Some(HOST_LOAD_FAILED)
    {
        return Err(Early::Error(format!("cannot load {CHILD_DLL}")));
    }
    Ok(classify(&status, code))
}

/// Creates a new folder for this run in the temp folder. Its name holds the process id and a counter, so a folder that
/// an earlier run left behind is skipped.
fn create_run_folder() -> Result<PathBuf, String> {
    let temp = env::temp_dir();
    let pid = process::id();
    for n in 0..100u32 {
        let folder = temp.join(format!("retax-run-{pid}-{n}"));
        match fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("cannot create the run folder: {err}")),
        }
    }
    Err("cannot create the run folder: every name is taken".to_string())
}

/// The arguments of the child: `run-child <folder> <program>`, and then the options that are given.
fn child_args(folder: &Path, program: &Path, options: RunOptions) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("run-child"),
        folder.as_os_str().to_os_string(),
        program.as_os_str().to_os_string(),
    ];
    if options.software_device {
        args.push(OsString::from(SOFTWARE_DEVICE));
    }
    if options.stop_on_missing {
        args.push(OsString::from(STOP_ON_MISSING));
    }
    args
}

/// Writes the host program for `program` into `folder`, starts it with the `run-child` arguments and `folder` as the run
/// folder, and waits for it. Returns its exit code. A child with no exit code gives `None`, which `classify` reads as a
/// crash.
fn run_child_process(
    folder: &Path,
    program: &Path,
    dll: &Path,
    options: RunOptions,
) -> Result<Option<i32>, Early> {
    let host = write_host(folder, program, dll)?;
    // The host inherits the error mode, so that a DLL that Windows cannot load raises no box.
    quiet_crash_dialogs();
    let status = Command::new(host)
        .args(child_args(folder, program, options))
        .status()
        .map_err(|err| Early::Error(format!("cannot start the program: {err}")))?;
    Ok(status.code())
}

/// Writes the host program into `folder` and returns its path. The host holds the per-thread data of `program` and loads
/// `dll`. A program that cannot be read, or whose image cannot be allocated, is not started, and the error gives the
/// reason. A program that fails any other check gets a host without per-thread data, and the child then reports why the
/// program is refused.
fn write_host(folder: &Path, program: &Path, dll: &Path) -> Result<PathBuf, Early> {
    let plan = host_plan(program)?;
    let cannot_write =
        |err: &dyn Display| Early::Error(format!("cannot write the host program: {err}"));
    let bytes = host_exe(plan.as_ref(), dll).map_err(|err| cannot_write(&err))?;
    let host = folder.join(HOST_FILE);
    // The file is closed at the end of this statement. Windows does not start a file that is open for writing.
    File::create_new(&host)
        .and_then(|mut file| file.write_all(&bytes))
        .map_err(|err| cannot_write(&err))?;
    Ok(host)
}

/// The per-thread data of `program` for its host, as `program_tls` gives it. The parent reads the program as the child
/// does, so a program that cannot be read gives the same reason.
fn host_plan(program: &Path) -> Result<Option<TlsPlan>, Early> {
    let bytes = read_program(program).map_err(Early::NotStarted)?;
    plan_for_host(program_tls(&bytes))
}

/// What the parent does with the result of `program_tls`. A failed allocation is the parent's own failure, so the parent
/// reports it. Every other error is left to the child, which reports it as before, and the host then has no per-thread
/// data.
fn plan_for_host(planned: Result<Option<TlsPlan>, LoadError>) -> Result<Option<TlsPlan>, Early> {
    match planned {
        Ok(plan) => Ok(plan),
        Err(LoadError::NoMemory) => Err(Early::NotStarted(LoadError::NoMemory.to_string())),
        Err(_) => Ok(None),
    }
}

/// Removes the run folder, trying up to `REMOVE_TRIES` times. Returns false if it is still there after the last try.
fn remove_run_folder(folder: &Path) -> bool {
    for _ in 1..REMOVE_TRIES {
        if remove_once(folder) {
            return true;
        }
        thread::sleep(REMOVE_WAIT);
    }
    remove_once(folder)
}

/// One attempt to remove the run folder. A folder that is already gone counts as removed.
fn remove_once(folder: &Path) -> bool {
    match fs::remove_dir_all(folder) {
        Ok(()) => true,
        Err(err) => err.kind() == io::ErrorKind::NotFound,
    }
}

/// Prints what the program did. Returns the exit code that `retax run` gives for it.
fn report(outcome: &Outcome) -> ExitCode {
    match outcome {
        Outcome::Returned(value) => {
            println!("program returned {value}");
            ExitCode::SUCCESS
        }
        Outcome::EndedItself(code) => {
            println!("program ended itself with code {code}");
            ExitCode::SUCCESS
        }
        Outcome::Stopped => {
            eprintln!("error: program was stopped");
            ExitCode::from(1)
        }
        Outcome::Crashed(code) => {
            eprintln!("error: program crashed with exception {code:#010x}");
            ExitCode::from(1)
        }
        Outcome::ChildCrashed(code) => {
            eprintln!("error: retax crashed before the program started (exception {code:#010x})");
            ExitCode::from(1)
        }
        Outcome::NotLoaded => {
            eprintln!("error: program was not started");
            ExitCode::from(1)
        }
    }
}

/// The child half of `retax run`. It runs in its own process, so a crash or an exit of the program does not take the
/// report with it. It writes `loaded` to the status file once the program is loaded, and `returned N` once the program
/// has returned. It exits with 3 when the program cannot be read or loaded, when the title drive cannot be set up, or
/// when running it fails before its entry point, such as a DLL's start routine that reports failure; in that last case
/// it first writes `not started`. It exits with 1 for any other failure, with `STOP_EXIT` when `stop_program` stops
/// the program and writes its line, and with `UNRECORDED_STOP` when it stops the program and cannot write that line.
/// With the software device option, the graphics device is Windows' software device. With `in_slot_zero`, the
/// program's per-thread data is in slot 0, which needs this process's executable to be the host program that holds
/// that data.
pub fn run_child(folder: &Path, program: &Path, options: RunOptions, in_slot_zero: bool) -> u8 {
    quiet_crash_dialogs();
    if options.software_device {
        retax_gpu::set_device_choice(DeviceChoice::Software);
    }
    match child_steps(folder, program, options, in_slot_zero) {
        Ok(()) => 0,
        Err(stop) => {
            for line in stop.text.lines() {
                eprintln!("error: {line}");
            }
            stop.code
        }
    }
}

/// Why the child stopped before the program ended: the exit code, and the text to print.
struct Stop {
    code: u8,
    text: String,
}

/// The child's steps, in order. The status file is created before the program is read, and `loaded` is written before the
/// program runs. So a program runs only when the parent can see that it loaded.
fn child_steps(
    folder: &Path,
    program: &Path,
    options: RunOptions,
    in_slot_zero: bool,
) -> Result<(), Stop> {
    let mut status = File::create_new(folder.join(STATUS_FILE)).map_err(|err| Stop {
        code: 1,
        text: format!("cannot create the status file: {err}"),
    })?;
    let stop_copy = status.try_clone().map_err(|err| Stop {
        code: 1,
        text: format!("cannot copy the status file handle: {err}"),
    })?;
    // `run_child` runs once in each process, so the cell is still empty here.
    STOP_STATUS.set(stop_copy).map_err(|_| Stop {
        code: 1,
        text: "the status file for a stop is already set".to_string(),
    })?;
    // The graphics and storage stops end the run in the same way, so they call `stop_program` too. The hooks are set
    // before the program loads.
    retax_gpu::set_stop_hook(stop_program);
    retax_dstorage::set_stop_hook(stop_program);
    // The title drive is the program's folder. It is set before the program loads, so the first file call finds it.
    retax_files::install(program_folder(program)).map_err(|err| Stop {
        code: 3,
        text: format!("cannot set up the title drive: {err}"),
    })?;
    let loaded = load_program(program, folder, options, in_slot_zero)
        .map_err(|text| Stop { code: 3, text })?;
    record(&mut status, "loaded")?;
    let returned = returned_or_not_started(&mut status, run_program(loaded))?;
    record(&mut status, format!("returned {returned}"))?;
    Ok(())
}

/// What the program returned, from the result of `run_program`. Every error is recorded as `not started`, with exit
/// code 3. That is true of each of them: `Loaded::run` (`retax-loader/src/process.rs`) can fail only while it finds the
/// function pointers, opens the forwarding of thread events and starts the DLLs, all before it calls the program's entry
/// point, and after that call it returns only `Ok`.
fn returned_or_not_started(status: &mut File, result: Result<u32, LoadError>) -> Result<u32, Stop> {
    match result {
        Ok(returned) => Ok(returned),
        Err(err) => {
            record(status, "not started")?;
            Err(Stop {
                code: 3,
                text: err.to_string(),
            })
        }
    }
}

/// Runs `loaded` and returns what its entry point returns. This is the one place in retax where a program's code is
/// called. It runs in the child process, which exists only to run the program, so a program that corrupts it costs only
/// the child.
#[allow(
    unsafe_code,
    reason = "the child process exists to run the program, and is expendable"
)]
fn run_program(loaded: Loaded) -> Result<u32, LoadError> {
    // SAFETY: `loaded` came from `load_with_libraries`, which checked that the routines and entry points of the program
    // and of each DLL lie in executable memory of their own images. retax cannot check what their code does, or that it
    // meets the contract that `run` states. That is accepted on purpose: `retax run` runs the program with the user's
    // full rights, and this call runs only in the child process, which can be lost.
    unsafe { loaded.run() }
}

/// The bytes of `program`, which the parent and the child both read. The error is the reason for the refusal, with one
/// line.
fn read_program(program: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(program).map_err(|err| format!("cannot read the program: {err}"))?;
    read_limited(file, 0, MAX_FILE_LEN, "program")
}

/// Reads the program and loads it with the stand-ins and the DLLs beside it. The helper DLLs of the modules that need
/// one go into `folder`. With `--stop-on-missing`, each import that nothing answers gets a stand-in, which calls
/// `stop_program` when the program calls it. The loaded program's allocation hooks are then given to `xmem.dll`. The
/// error is the text to print, which has one line for each problem.
fn load_program(
    program: &Path,
    folder: &Path,
    options: RunOptions,
    in_slot_zero: bool,
) -> Result<Loaded, String> {
    let bytes = read_program(program)?;
    // A name that is not Unicode can equal no import name, so the empty name serves for it.
    let name = program.file_name().and_then(OsStr::to_str);
    let mut find = beside_finder(program_folder(program), name.unwrap_or_default());
    let stop_on_missing = options
        .stop_on_missing
        .then_some(stop_program as fn(&str) -> !);
    let load = LoadOptions {
        stop_on_missing,
        program_in_slot_zero: in_slot_zero,
    };
    let loaded = load_with_options(&bytes, &stand_ins::table(), &mut find, folder, load)
        .map_err(|err| err.to_string())?;
    install_xmem(&loaded)?;
    Ok(loaded)
}

/// Gives the functions of `xmem.dll` the allocation hooks that the program of `loaded` exports, if it exports them, and
/// `stop_program`. It is called before `Loaded::run`, so none of the code of the program or of its DLLs has run: their
/// thread routines, entry points and the program's entry point are all called there. The error is the reason the
/// program is refused.
#[allow(
    unsafe_code,
    reason = "xmem.dll calls the addresses that it is given here"
)]
fn install_xmem(loaded: &Loaded) -> Result<(), String> {
    let export = loaded
        .read_program_export(HOOKS_EXPORT, HOOKS_LEN)
        .map_err(|err| err.to_string())?;
    let hooks = match export {
        Some(bytes) => {
            AllocationHooks::from_export(&bytes, |address| loaded.is_program_code(address))?
        }
        None => None,
    };
    // SAFETY: `from_export` found each address of `hooks` in the executable code of this program's image, and retax
    // never unmaps it. That they are functions with the signatures of `XMemAlloc` and `XMemFree` is what the program
    // says by exporting the table. retax cannot check that, so it accepts it, as it accepts the entry point in
    // `run_program`.
    unsafe { retax_xmem::install(hooks, stop_program) }
}

/// The library finder for the program with the file name `program` in `folder`. The folder is listed once, at the first
/// call. The loader calls the finder for each plain import name, also one that a stand-in or Windows then answers, so
/// only a program that imports no such name causes no listing. In a folder that cannot be listed, each name is looked up
/// by its path instead, so that a DLL there is not passed over.
fn beside_finder<'a>(
    folder: &'a Path,
    program: &'a str,
) -> impl FnMut(&str) -> Result<Option<Vec<u8>>, String> + 'a {
    let mut listed = None;
    move |name: &str| {
        let listed = listed.get_or_insert_with(|| list_folder(folder).map(IndexedListing::new));
        find_in(folder, program, listed, name)
    }
}

/// The library `name` from `folder`, which was `listed`.
fn find_in(
    folder: &Path,
    program: &str,
    listed: &io::Result<IndexedListing>,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    match listed {
        Ok(listed) => find_beside(folder, program, listed, name),
        Err(_) => probe_beside(folder, program, name),
    }
}

/// The library `name` from a folder that cannot be listed, looked up by its path: `None` if nothing is there. The
/// refusals are those of `find_beside`, except the one for two matches, which needs a listing. So in a case-sensitive
/// folder that cannot be listed, of two files whose names differ only in case one is read without a refusal, and a file
/// whose name differs in case from `name` is not found.
fn probe_beside(folder: &Path, program: &str, name: &str) -> Result<Option<Vec<u8>>, String> {
    let path = folder.join(name);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(cannot_read(&err)),
    };
    if name.eq_ignore_ascii_case(program) {
        Err(OWN_FILE.to_string())
    } else if !metadata.is_file() {
        Err(NOT_A_FILE.to_string())
    } else {
        read_beside(&path).map(Some)
    }
}

/// The refusal for a library whose file cannot be read. The text of an `io::Error` names no path.
fn cannot_read(err: &io::Error) -> String {
    format!("{CANNOT_READ}: {err}")
}

/// The names in `folder`, each with whether it is a regular file, or `None` if its type cannot be read. A link is not
/// followed, so it is not a regular file, whatever it leads to. A name that is not Unicode is left out, since it can
/// equal no import name.
fn list_folder(folder: &Path) -> io::Result<Listing> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string() {
            let is_file = entry.file_type().ok().map(|file_type| file_type.is_file());
            entries.push((name, is_file));
        }
    }
    Ok(entries)
}

/// The index in `listed.entries`, the listing of the program's folder, of the library `name`, ignoring ASCII case, or
/// `None` if no entry has that name. Refused: more than one match, the program's own file, whose name is `program`, a
/// match that is not a regular file, and a match whose type cannot be read.
fn pick(listed: &IndexedListing, program: &str, name: &str) -> Result<Option<usize>, String> {
    let Some(&only) = listed.by_name.get(&name.to_ascii_lowercase()) else {
        return Ok(None);
    };
    let index = only.ok_or_else(|| MORE_THAN_ONE.to_string())?;
    // The index holds positions in `entries`. If one did not, the name is refused and not passed over.
    let (entry, is_file) = listed
        .entries
        .get(index)
        .ok_or_else(|| CANNOT_READ.to_string())?;
    if entry.eq_ignore_ascii_case(program) {
        Err(OWN_FILE.to_string())
    } else {
        match is_file {
            Some(true) => Ok(Some(index)),
            Some(false) => Err(NOT_A_FILE.to_string()),
            None => Err(CANNOT_READ.to_string()),
        }
    }
}

/// The bytes of the library `name` from `folder`, which was `listed`, or `None` if it is not there. The file is read
/// by `read_beside`.
fn find_beside(
    folder: &Path,
    program: &str,
    listed: &IndexedListing,
    name: &str,
) -> Result<Option<Vec<u8>>, String> {
    let Some(index) = pick(listed, program, name)? else {
        return Ok(None);
    };
    // `pick` gives an index into `entries`. If it did not, the name is refused and not passed over.
    let (file_name, _) = listed
        .entries
        .get(index)
        .ok_or_else(|| NOT_A_FILE.to_string())?;
    read_beside(&folder.join(file_name)).map(Some)
}

/// The bytes of the library at `path`. The type and the size are checked on the opened file, not by its path, and no
/// more than `MAX_FILE_LEN` bytes are read.
fn read_beside(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|err| cannot_read(&err))?;
    let metadata = file.metadata().map_err(|err| cannot_read(&err))?;
    if !metadata.is_file() {
        return Err(NOT_A_FILE.to_string());
    }
    if metadata.len() > MAX_FILE_LEN {
        return Err(TOO_LARGE.to_string());
    }
    read_limited(file, metadata.len(), MAX_FILE_LEN, "file")
}

/// Reads at most `max_len` bytes from `reader`. Longer input is refused with `TOO_LARGE`. The read stops one byte past
/// the limit, so an endless input is never read in full. `len` is the length of the input if it is already known, and 0
/// if not; the buffer is reserved for that many bytes and one more, so that input of that length does not make it grow.
/// A read error names the input as `what`.
fn read_limited(reader: impl Read, len: u64, max_len: u64, what: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    if let Some(capacity) = usize::try_from(len.min(max_len))
        .ok()
        .and_then(|len| len.checked_add(1))
    {
        bytes
            .try_reserve_exact(capacity)
            .map_err(|err| format!("cannot read the {what}: {err}"))?;
    }
    reader
        .take(max_len.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot read the {what}: {err}"))?;
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > max_len {
        return Err(TOO_LARGE.to_string());
    }
    Ok(bytes)
}

/// Reads the first `STATUS_LIMIT` bytes of the status file, which the program can write to as well. A read error gives
/// the empty text, which has no lines. Bytes that are not UTF-8 are replaced.
fn read_status(reader: impl Read) -> String {
    let mut bytes = Vec::new();
    if reader.take(STATUS_LIMIT).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Writes one line to the status file, with its newline, in one write call, so a write from another handle cannot
/// land between the text and its newline. A failed write stops the child with exit code 1.
fn record(status: &mut impl Write, line: impl Display) -> Result<(), Stop> {
    let with_newline = format!("{line}\n");
    status
        .write_all(with_newline.as_bytes())
        .map_err(|err| Stop {
            code: 1,
            text: format!("cannot write the status file: {err}"),
        })
}

/// Writes the `stopped` line to `status`, which is a copy of the status file that shares its file offset, so the line
/// comes after the lines already written. It is one write call, as `record` makes each line.
fn record_stop(mut status: impl Write) -> io::Result<()> {
    status.write_all(b"stopped\n")
}

/// The exit code that `stop_program` ends the child with. A stop whose `stopped` line was written ends with
/// `STOP_EXIT`, which the parent reads as a stop. A stop whose line was not written ends with `UNRECORDED_STOP`,
/// which the parent reads as a crash, so that a stop never reads as an exit of the program.
fn stop_exit_code(recorded: bool) -> u32 {
    if recorded {
        u32::from(STOP_EXIT)
    } else {
        UNRECORDED_STOP
    }
}

/// Prints `text` as an error line on stderr. `eprintln!` panics when stderr cannot be written, and a panic in a stop
/// would end the process before the stop is recorded, so a failed write is ignored here.
fn print_error(text: &str) {
    let _ = writeln!(io::stderr(), "error: {text}");
}

/// Stops the program. The first stop prints `message` as an error, writes `stopped` to the status file and ends the
/// child with `STOP_EXIT`. If the line cannot be written, the reason is printed too, and the child ends with
/// `UNRECORDED_STOP` instead. A message that cannot be printed is dropped, and the stop goes on. No end call runs
/// and no DLL is told that the process ends, since the program is stopped in a state that may be broken. A later stop
/// waits here, so that its text is not printed beside the first one.
fn stop_program(message: &str) -> ! {
    if STOPPING.swap(true, Ordering::SeqCst) {
        loop {
            thread::park();
        }
    }
    print_error(message);
    let recorded = match STOP_STATUS.get() {
        Some(status) => {
            record_stop(status).map_err(|err| format!("cannot write the status file: {err}"))
        }
        None => Err("the status file of the child is not set".to_string()),
    };
    if let Err(reason) = &recorded {
        print_error(reason);
    }
    end_now(stop_exit_code(recorded.is_ok()))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::ops::Deref;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::symlink_file;
    use std::time::Instant;

    use super::*;

    #[test]
    fn returned_line_gives_the_result() {
        assert_eq!(
            classify("loaded\nreturned 7\n", Some(0)),
            Outcome::Returned(7)
        );
    }

    #[test]
    fn returned_line_counts_even_without_a_loaded_line() {
        assert_eq!(classify("returned 7\n", Some(0)), Outcome::Returned(7));
    }

    #[test]
    fn exit_with_a_crash_code_is_a_crash() {
        assert_eq!(
            classify("loaded\n", Some(0xC000_0005_u32.cast_signed())),
            Outcome::Crashed(0xC000_0005)
        );
    }

    #[test]
    fn exit_with_an_ordinary_code_ended_itself() {
        assert_eq!(classify("loaded\n", Some(3)), Outcome::EndedItself(3));
    }

    #[test]
    fn exit_with_the_breakpoint_code_is_a_crash() {
        assert_eq!(
            classify("loaded\n", Some(0x8000_0003_u32.cast_signed())),
            Outcome::Crashed(0x8000_0003)
        );
    }

    #[test]
    fn no_loaded_line_means_the_program_never_started() {
        assert_eq!(classify("", Some(3)), Outcome::NotLoaded);
    }

    #[test]
    fn a_returned_line_without_a_number_is_ignored() {
        assert_eq!(
            classify("loaded\nreturned x\n", Some(0)),
            Outcome::EndedItself(0)
        );
    }

    #[test]
    fn a_missing_exit_code_is_a_crash() {
        assert_eq!(classify("loaded\n", None), Outcome::Crashed(u32::MAX));
    }

    #[test]
    fn a_returned_line_cut_short_is_not_a_result() {
        // The status read stopped in the middle of the result, so the line has no newline and is not a result.
        assert_eq!(
            classify("loaded\nreturned 12", Some(0)),
            Outcome::EndedItself(0)
        );
    }

    #[test]
    fn a_loaded_line_cut_short_is_not_loaded() {
        assert_eq!(classify("loaded", Some(3)), Outcome::NotLoaded);
    }

    #[test]
    fn a_crash_before_the_loaded_line_is_a_child_crash() {
        assert_eq!(
            classify("", Some(0xC000_0005_u32.cast_signed())),
            Outcome::ChildCrashed(0xC000_0005)
        );
    }

    #[test]
    fn a_missing_exit_code_before_the_loaded_line_is_a_child_crash() {
        assert_eq!(classify("", None), Outcome::ChildCrashed(u32::MAX));
    }

    #[test]
    fn a_returned_line_without_a_loaded_line_still_counts_as_started() {
        assert_eq!(
            classify("returned 7\n", Some(0xC000_0005_u32.cast_signed())),
            Outcome::Crashed(0xC000_0005)
        );
    }

    #[test]
    fn returned_line_with_a_nonzero_exit_code_ended_itself() {
        assert_eq!(
            classify("loaded\nreturned 7\n", Some(3)),
            Outcome::EndedItself(3)
        );
    }

    #[test]
    fn returned_line_with_a_crash_code_is_a_crash() {
        assert_eq!(
            classify("loaded\nreturned 7\n", Some(0xC000_0005_u32.cast_signed())),
            Outcome::Crashed(0xC000_0005)
        );
    }

    #[test]
    fn returned_line_with_a_guard_page_code_is_a_crash() {
        assert_eq!(
            classify("loaded\nreturned 7\n", Some(0x8000_0001_u32.cast_signed())),
            Outcome::Crashed(0x8000_0001)
        );
    }

    #[test]
    fn returned_line_with_no_exit_code_is_a_crash() {
        assert_eq!(
            classify("loaded\nreturned 7\n", None),
            Outcome::Crashed(u32::MAX)
        );
    }

    #[test]
    fn guard_page_misalignment_breakpoint_and_single_step_are_crashes() {
        for code in [0x8000_0001_u32, 0x8000_0002, 0x8000_0003, 0x8000_0004] {
            assert_eq!(
                classify("loaded\n", Some(code.cast_signed())),
                Outcome::Crashed(code),
                "exit code {code:#010x}"
            );
        }
    }

    #[test]
    fn other_codes_in_the_0x8000_range_ended_the_program_itself() {
        assert_eq!(
            classify("loaded\n", Some(0x8000_0005_u32.cast_signed())),
            Outcome::EndedItself(0x8000_0005)
        );
    }

    #[test]
    fn a_not_started_line_with_exit_code_3_is_not_loaded() {
        assert_eq!(
            classify("loaded\nnot started\n", Some(3)),
            Outcome::NotLoaded
        );
    }

    #[test]
    fn a_not_started_line_with_another_exit_code_does_not_count() {
        for code in [0, 1] {
            assert_eq!(
                classify("loaded\nnot started\n", Some(code)),
                Outcome::EndedItself(code.cast_unsigned()),
                "exit code {code}"
            );
        }
        assert_eq!(
            classify("loaded\nnot started\n", Some(0xC000_0005_u32.cast_signed())),
            Outcome::Crashed(0xC000_0005)
        );
        assert_eq!(
            classify("loaded\nnot started\n", None),
            Outcome::Crashed(u32::MAX)
        );
    }

    #[test]
    fn a_not_started_line_beside_a_returned_line_does_not_count() {
        assert_eq!(
            classify("loaded\nreturned 7\nnot started\n", Some(3)),
            Outcome::EndedItself(3)
        );
    }

    #[test]
    fn a_not_started_line_cut_short_does_not_count() {
        assert_eq!(
            classify("loaded\nnot started", Some(3)),
            Outcome::EndedItself(3)
        );
    }

    #[test]
    fn a_stopped_line_with_exit_code_4_is_a_stop() {
        assert_eq!(classify("loaded\nstopped\n", Some(4)), Outcome::Stopped);
    }

    #[test]
    fn a_stopped_line_without_a_loaded_line_is_a_stop() {
        assert_eq!(classify("stopped\n", Some(4)), Outcome::Stopped);
    }

    #[test]
    fn a_stopped_line_is_a_stop_whatever_the_exit_code() {
        for code in [
            Some(0),
            Some(1),
            Some(4),
            Some(0xC000_0005_u32.cast_signed()),
            None,
        ] {
            assert_eq!(
                classify("loaded\nstopped\n", code),
                Outcome::Stopped,
                "exit code {code:?}"
            );
        }
    }

    #[test]
    fn a_stopped_line_beside_a_returned_line_is_a_stop() {
        // The program returned on its main thread, and then another thread called a missing function, so the stop
        // comes after the result.
        assert_eq!(
            classify("loaded\nreturned 7\nstopped\n", Some(4)),
            Outcome::Stopped
        );
        assert_eq!(
            classify("loaded\nreturned 7\nstopped\n", Some(0)),
            Outcome::Stopped
        );
    }

    #[test]
    fn a_stopped_line_cut_short_does_not_count() {
        assert_eq!(
            classify("loaded\nstopped", Some(4)),
            Outcome::EndedItself(4)
        );
    }

    #[test]
    fn the_stop_line_comes_after_the_lines_already_written() {
        // The copy that a stop writes through shares the file offset, so its line follows the `loaded` line.
        let folder = scratch_dir("stop_line");
        let mut status = File::create_new(folder.join(STATUS_FILE)).unwrap();
        let copy = status.try_clone().unwrap();
        writeln!(status, "loaded").unwrap();

        record_stop(&copy).unwrap();

        drop(status);
        drop(copy);
        assert_eq!(
            fs::read_to_string(folder.join(STATUS_FILE)).unwrap(),
            "loaded\nstopped\n"
        );
    }

    /// Stands for another thread that writes to the same status file. After every write call that it receives, a stop
    /// line lands, as a stop from a clone of the handle could land between the writes of one line. `calls` keeps the
    /// bytes of each write call, and `text` keeps everything written.
    #[derive(Default)]
    struct StopAfterEachWrite {
        calls: Vec<Vec<u8>>,
        text: Vec<u8>,
    }

    impl Write for StopAfterEachWrite {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.calls.push(buf.to_vec());
            self.text.extend_from_slice(buf);
            self.text.extend_from_slice(b"stopped\n");
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_stop_from_another_thread_cannot_split_the_returned_line() {
        let mut status = StopAfterEachWrite::default();
        assert!(record(&mut status, "returned 7").is_ok());
        let text = String::from_utf8(status.text).unwrap();
        assert_eq!(text.lines().collect::<Vec<_>>(), ["returned 7", "stopped"]);
        assert_eq!(classify(&text, Some(4)), Outcome::Stopped);
    }

    #[test]
    fn the_stop_line_is_one_write_call() {
        let mut status = StopAfterEachWrite::default();
        record_stop(&mut status).unwrap();
        assert_eq!(status.calls, [b"stopped\n".to_vec()]);
    }

    #[test]
    fn a_status_line_that_cannot_be_written_stops_the_child_with_exit_code_1() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("broken"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let stop = record(&mut Broken, "stopped").unwrap_err();

        assert_eq!(stop.code, 1);
        assert_eq!(stop.text, "cannot write the status file: broken");
    }

    #[test]
    fn a_stop_whose_line_is_recorded_ends_with_the_stop_code() {
        assert_eq!(stop_exit_code(true), u32::from(STOP_EXIT));
    }

    #[test]
    fn a_stop_whose_line_is_not_recorded_ends_with_a_crash_code() {
        // The parent reads this exit as a crash, so a stop that could not be recorded never reads as a normal exit.
        let code = stop_exit_code(false);
        assert_eq!(code, 0xC000_0001);
        assert_eq!(
            classify("loaded\n", Some(code.cast_signed())),
            Outcome::Crashed(0xC000_0001)
        );
    }

    #[test]
    fn the_child_gets_the_option_after_its_folder_and_program() {
        let options = RunOptions {
            stop_on_missing: true,
            ..RunOptions::default()
        };
        assert_eq!(
            child_args(Path::new("folder"), Path::new("game.exe"), options),
            ["run-child", "folder", "game.exe", "--stop-on-missing"].map(OsString::from)
        );
    }

    #[test]
    fn the_child_gets_no_option_when_none_is_given() {
        assert_eq!(
            child_args(
                Path::new("folder"),
                Path::new("game.exe"),
                RunOptions::default()
            ),
            ["run-child", "folder", "game.exe"].map(OsString::from)
        );
    }

    #[test]
    fn both_options_are_accepted_by_run_and_carried_to_the_child() {
        let args =
            ["run", "--software-device", "game.exe", "--stop-on-missing"].map(OsString::from);
        let Ok(crate::Command::Run(program, options)) = crate::parse_command(&args) else {
            panic!("run refused both options");
        };
        assert_eq!(
            child_args(Path::new("folder"), &program, options),
            [
                "run-child",
                "folder",
                "game.exe",
                "--software-device",
                "--stop-on-missing",
            ]
            .map(OsString::from)
        );
    }

    /// The environment variable that marks a child process of this test binary. Its value is the folder that the child
    /// uses. A stop ends the process, so the tests of stops run in a child and read how it ended.
    const CHILD_FOLDER: &str = "RETAX_RUN_UNIT_CHILD_FOLDER";

    /// Runs the test `name` in a child process of this test binary, with `folder` in `CHILD_FOLDER`. Gives the exit
    /// code of the child and its stderr. A name that matches no test runs zero tests and passes, so the child must run
    /// exactly one.
    fn run_in_child(name: &str, folder: &Path) -> (Option<i32>, String) {
        let output = Command::new(env::current_exe().expect("the path of this test binary"))
            .args([name, "--exact", "--nocapture"])
            .env(CHILD_FOLDER, folder)
            .output()
            .expect("the child process starts");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("running 1 test\n"),
            "{name} did not run as exactly one test:\n{stdout}"
        );
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    #[test]
    fn a_stop_that_cannot_write_its_status_line_ends_as_a_crash() {
        if let Some(folder) = env::var_os(CHILD_FOLDER) {
            // The status file has its `loaded` line, and then the stop's own write fails, because the handle is
            // read-only.
            let folder = PathBuf::from(folder);
            let mut status = File::create_new(folder.join(STATUS_FILE)).unwrap();
            writeln!(status, "loaded").unwrap();
            let read_only = File::open(folder.join(STATUS_FILE)).unwrap();
            let _ = STOP_STATUS.set(read_only);
            stop_program("a stop whose status line cannot be written");
        }
        let folder = scratch_dir("stop_read_only_status");

        let (code, stderr) = run_in_child(
            "run::tests::a_stop_that_cannot_write_its_status_line_ends_as_a_crash",
            &folder,
        );

        assert!(
            stderr.contains("cannot write the status file"),
            "exit code {code:?}:\n{stderr}"
        );
        assert_eq!(
            code,
            Some(UNRECORDED_STOP.cast_signed()),
            "stderr:\n{stderr}"
        );
        let status = fs::read_to_string(folder.join(STATUS_FILE)).unwrap();
        assert_eq!(status, "loaded\n", "exit code {code:?}");
        let outcome = classify(&status, code);
        assert!(
            matches!(outcome, Outcome::Crashed(_)),
            "exit code {code:?} gave {outcome:?}"
        );
    }

    #[test]
    fn a_stop_while_a_thread_exits_is_recorded_and_classified_as_a_stop() {
        // The stop is the drop of a thread-local value, which runs while the thread exits.
        struct StopOnDrop;

        impl Drop for StopOnDrop {
            fn drop(&mut self) {
                stop_program("a stop while a thread exits");
            }
        }

        thread_local! {
            static STOP_ON_DROP: StopOnDrop = const { StopOnDrop };
        }

        if let Some(folder) = env::var_os(CHILD_FOLDER) {
            let folder = PathBuf::from(folder);
            let status = File::create_new(folder.join(STATUS_FILE)).unwrap();
            let _ = STOP_STATUS.set(status.try_clone().unwrap());
            thread::spawn(|| STOP_ON_DROP.with(|_| {})).join().unwrap();
        }
        let folder = scratch_dir("stop_while_a_thread_exits");

        let (code, stderr) = run_in_child(
            "run::tests::a_stop_while_a_thread_exits_is_recorded_and_classified_as_a_stop",
            &folder,
        );

        assert!(
            stderr.contains("error: a stop while a thread exits\n"),
            "exit code {code:?}:\n{stderr}"
        );
        assert_eq!(code, Some(i32::from(STOP_EXIT)), "stderr:\n{stderr}");
        let status = fs::read_to_string(folder.join(STATUS_FILE)).unwrap();
        assert_eq!(status, "stopped\n", "exit code {code:?}");
        assert_eq!(
            classify(&status, code),
            Outcome::Stopped,
            "exit code {code:?}"
        );
    }

    #[test]
    fn every_error_from_the_run_is_recorded_as_not_started() {
        let folder = scratch_dir("run_errors");
        let errors = [
            LoadError::StartFailed("a.dll".to_string()),
            LoadError::OutOfBounds("code address"),
            LoadError::Refused("a program has already been loaded in this process".to_string()),
        ];

        for (index, error) in errors.into_iter().enumerate() {
            let path = folder.join(index.to_string());
            let mut status = File::create_new(&path).unwrap();
            let text = error.to_string();

            let Err(stop) = returned_or_not_started(&mut status, Err(error)) else {
                panic!("{text}: an error is not a result");
            };

            assert_eq!((stop.code, &stop.text), (3, &text));
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                "not started\n",
                "{text}"
            );
        }
    }

    #[test]
    fn a_returned_value_records_nothing_yet() {
        let folder = scratch_dir("run_returned");
        let path = folder.join("status");
        let mut status = File::create_new(&path).unwrap();

        let returned = returned_or_not_started(&mut status, Ok(7));

        drop(status);
        let written = fs::read_to_string(&path).unwrap();
        assert!(matches!(returned, Ok(7)));
        assert_eq!(written, "");
    }

    #[test]
    fn a_status_file_is_read_whole_when_it_is_small() {
        assert_eq!(
            read_status(&b"loaded\nreturned 7\n"[..]),
            "loaded\nreturned 7\n"
        );
    }

    #[test]
    fn a_status_file_past_the_cap_is_read_as_its_first_bytes() {
        let file = (&b"loaded\n"[..]).chain(io::repeat(b'x').take(1024 * 1024));
        let text = read_status(file);
        assert_eq!(text.len(), 4096);
        assert!(text.starts_with("loaded\n"));
    }

    #[test]
    fn a_returned_line_past_the_cap_is_not_read() {
        // The first 4096 bytes are "loaded" and 4089 x's, so the returned line after them is not read.
        let mut file = String::from("loaded\n");
        file.push_str(&"x".repeat(4089));
        file.push_str("\nreturned 7\n");
        assert_eq!(
            classify(&read_status(file.as_bytes()), Some(0)),
            Outcome::EndedItself(0)
        );
    }

    #[test]
    fn a_read_error_gives_no_status() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("broken"))
            }
        }
        assert_eq!(read_status(Broken), "");
    }

    #[test]
    fn input_of_exactly_the_limit_is_read_whole() {
        assert_eq!(
            read_limited(&b"0123"[..], 0, 4, "program"),
            Ok(b"0123".to_vec())
        );
    }

    #[test]
    fn input_one_byte_past_the_limit_is_refused() {
        assert_eq!(
            read_limited(&b"01234"[..], 0, 4, "program"),
            Err(TOO_LARGE.to_string())
        );
    }

    #[test]
    fn endless_input_is_cut_off_one_byte_past_the_limit() {
        assert_eq!(
            read_limited(std::io::repeat(7), 0, 4, "program"),
            Err(TOO_LARGE.to_string())
        );
    }

    /// A folder listing: each name, and whether it is a regular file.
    fn listing(entries: &[(&str, bool)]) -> Listing {
        entries
            .iter()
            .map(|&(name, is_file)| (name.to_string(), Some(is_file)))
            .collect()
    }

    /// The indexed listing of a folder with these entries.
    fn indexed(entries: &[(&str, bool)]) -> IndexedListing {
        IndexedListing::new(listing(entries))
    }

    /// A test folder, removed when the test ends, also when an assertion failed.
    struct Scratch(PathBuf);

    impl Deref for Scratch {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A new, empty folder in the temp folder, unique to this test run.
    fn scratch_dir(name: &str) -> Scratch {
        let path = env::temp_dir().join(format!("retax-{}-run-test-{name}", process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        Scratch(path)
    }

    #[test]
    fn pick_matches_a_name_ignoring_ascii_case() {
        let entries = indexed(&[("game.exe", true), ("Lower.DLL", true)]);
        assert_eq!(pick(&entries, "game.exe", "lower.dll"), Ok(Some(1)));
    }

    #[test]
    fn pick_gives_nothing_when_no_name_matches() {
        let entries = indexed(&[("game.exe", true), ("lower.dll.bak", true)]);
        assert_eq!(pick(&entries, "game.exe", "lower.dll"), Ok(None));
    }

    #[test]
    fn pick_refuses_two_matches() {
        let entries = indexed(&[("a.dll", true), ("A.dll", true)]);
        assert_eq!(
            pick(&entries, "game.exe", "a.dll"),
            Err("more than one file in the program's folder has this name".to_string())
        );
    }

    #[test]
    fn pick_refuses_the_programs_own_name_as_a_loop() {
        let entries = indexed(&[("Game.exe", true)]);
        assert_eq!(
            pick(&entries, "game.exe", "GAME.EXE"),
            Err("the name is the program's own file, which is a loop".to_string())
        );
    }

    #[test]
    fn pick_refuses_a_match_that_is_not_a_file() {
        let entries = indexed(&[("a.dll", false)]);
        assert_eq!(
            pick(&entries, "game.exe", "a.dll"),
            Err("what has this name in the program's folder is not a file".to_string())
        );
    }

    #[test]
    fn pick_refuses_a_match_whose_type_cannot_be_read() {
        let entries = IndexedListing::new(vec![("a.dll".to_string(), None)]);
        assert_eq!(
            pick(&entries, "game.exe", "a.dll"),
            Err("cannot read the file".to_string())
        );
    }

    #[test]
    fn many_names_are_looked_up_in_a_large_folder_without_reading_the_listing_for_each() {
        // A folder of 100,000 files and as many names as one file may import libraries. Reading the whole listing for
        // each name takes far longer than the limit below, and one index of it takes far less.
        let file = |n: u32| format!("a-long-common-library-name-{n:06}.dll");
        let entries: Listing = (0..100_000).map(|n| (file(n), Some(true))).collect();
        let start = Instant::now();
        let entries = IndexedListing::new(entries);

        for n in 100_000..104_096 {
            assert_eq!(pick(&entries, "game.exe", &file(n)), Ok(None));
        }
        assert_eq!(
            pick(&entries, "game.exe", &file(99_999).to_uppercase()),
            Ok(Some(99_999))
        );

        let took = start.elapsed();
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn the_matching_file_is_read_and_a_name_with_no_file_gives_nothing() {
        let folder = scratch_dir("reads");
        fs::write(folder.join("Lower.dll"), b"bytes").unwrap();
        let entries = indexed(&[("Lower.dll", true)]);

        let found = find_beside(&folder, "game.exe", &entries, "lower.DLL");
        let absent = find_beside(&folder, "game.exe", &entries, "upper.dll");

        assert_eq!(found, Ok(Some(b"bytes".to_vec())));
        assert_eq!(absent, Ok(None));
    }

    #[test]
    fn the_buffer_for_a_library_is_reserved_from_its_length() {
        let folder = scratch_dir("reserved");
        fs::write(folder.join("a.dll"), vec![7u8; 100_000]).unwrap();

        let found = find_beside(&folder, "game.exe", &indexed(&[("a.dll", true)]), "a.dll");

        let bytes = found.unwrap().unwrap();
        assert_eq!((bytes.len(), bytes.capacity()), (100_000, 100_001));
    }

    #[test]
    fn a_listed_name_that_cannot_be_opened_is_refused_and_not_passed_over() {
        // The listing was made before the file was removed, or before a folder took its place.
        let folder = scratch_dir("changed");
        fs::create_dir(folder.join("dir.dll")).unwrap();
        let entries = indexed(&[("dir.dll", true), ("gone.dll", true)]);

        let results =
            ["dir.dll", "gone.dll"].map(|name| find_beside(&folder, "game.exe", &entries, name));

        for result in results {
            assert!(
                matches!(&result, Err(reason) if reason.starts_with("cannot read the file: ")),
                "{result:?}"
            );
        }
    }

    #[test]
    fn a_file_over_1_gib_is_refused_without_being_read() {
        let folder = scratch_dir("too_large");
        let file = File::create(folder.join("big.dll")).unwrap();
        file.set_len(MAX_FILE_LEN + 1).unwrap();
        // While this lock is held, Windows fails a read through any other handle, so a refusal that came after a read
        // would be a read error and not `TOO_LARGE`.
        file.lock().unwrap();

        let entries = indexed(&[("big.dll", true)]);
        let found = find_beside(&folder, "game.exe", &entries, "big.dll");

        assert_eq!(found, Err(TOO_LARGE.to_string()));
    }

    #[test]
    fn a_listing_does_not_follow_links_and_leaves_out_names_that_are_not_unicode() {
        let folder = scratch_dir("listing");
        fs::write(folder.join("file.dll"), b"x").unwrap();
        fs::create_dir(folder.join("dir.dll")).unwrap();
        symlink_file(folder.join("file.dll"), folder.join("link.dll")).unwrap();
        // An unpaired surrogate, which a name on NTFS can hold and Unicode text cannot, then ".dll".
        let odd = OsString::from_wide(&[0xD800, 0x2E, 0x64, 0x6C, 0x6C]);
        fs::write(folder.join(odd), b"x").unwrap();

        let entries = list_folder(&folder).map(|mut entries| {
            entries.sort();
            entries
        });

        assert_eq!(
            entries.unwrap(),
            listing(&[("dir.dll", false), ("file.dll", true), ("link.dll", false)])
        );
    }

    #[test]
    fn a_link_named_like_an_import_is_refused_and_not_followed() {
        let folder = scratch_dir("link_refused");
        fs::write(folder.join("target.bin"), b"x").unwrap();
        symlink_file(folder.join("target.bin"), folder.join("link.dll")).unwrap();

        let found = beside_finder(&folder, "game.exe")("link.dll");

        assert_eq!(
            found,
            Err("what has this name in the program's folder is not a file".to_string())
        );
    }

    #[test]
    fn the_folder_is_listed_once_at_the_first_call() {
        let folder = scratch_dir("listed_once");
        let mut find = beside_finder(&folder, "game.exe");
        // Written after the finder is made and before its first call, so it is listed.
        fs::write(folder.join("a.dll"), b"a").unwrap();
        let first = find("a.dll");
        // Written after the first call, so it is not listed.
        fs::write(folder.join("b.dll"), b"b").unwrap();
        let second = find("b.dll");

        assert_eq!(first, Ok(Some(b"a".to_vec())));
        assert_eq!(second, Ok(None));
    }

    #[test]
    fn a_folder_that_is_not_there_has_nothing_beside_the_program() {
        let folder = scratch_dir("not_listed");
        let missing = folder.join("missing");
        let mut find = beside_finder(&missing, "game.exe");

        let results = [find("a.dll"), find("b.dll")];

        for result in results {
            assert_eq!(result, Ok(None));
        }
    }

    /// What `find_in` gives for `name` in `folder` when the folder could not be listed.
    fn probed(folder: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
        let listed = Err(io::Error::from(io::ErrorKind::PermissionDenied));
        find_in(folder, "game.exe", &listed, name)
    }

    #[test]
    fn an_unlisted_folder_is_probed_for_each_name() {
        let folder = scratch_dir("probed");
        fs::write(folder.join("Lower.dll"), b"bytes").unwrap();

        let found = probed(&folder, "lower.DLL");
        let absent = probed(&folder, "upper.dll");

        assert_eq!(found, Ok(Some(b"bytes".to_vec())));
        assert_eq!(absent, Ok(None));
    }

    #[test]
    fn a_probe_refuses_what_is_not_a_regular_file() {
        let folder = scratch_dir("probed_not_file");
        fs::create_dir(folder.join("dir.dll")).unwrap();
        fs::write(folder.join("target.bin"), b"x").unwrap();
        symlink_file(folder.join("target.bin"), folder.join("link.dll")).unwrap();

        let results = ["dir.dll", "link.dll"].map(|name| probed(&folder, name));

        for result in results {
            assert_eq!(
                result,
                Err("what has this name in the program's folder is not a file".to_string())
            );
        }
    }

    #[test]
    fn a_probe_refuses_the_programs_own_file_and_a_file_that_is_too_large() {
        let folder = scratch_dir("probed_refusals");
        fs::write(folder.join("Game.exe"), b"x").unwrap();
        File::create(folder.join("big.dll"))
            .unwrap()
            .set_len(MAX_FILE_LEN + 1)
            .unwrap();

        let own = probed(&folder, "GAME.EXE");
        let big = probed(&folder, "big.dll");

        assert_eq!(
            own,
            Err("the name is the program's own file, which is a loop".to_string())
        );
        assert_eq!(big, Err(TOO_LARGE.to_string()));
    }

    #[test]
    fn a_probe_that_fails_refuses_that_name_only() {
        let folder = scratch_dir("probe_error");
        fs::write(folder.join("a.dll"), b"a").unwrap();

        // Windows allows no `*` in a file name, so the probe fails with an error other than "not found".
        let bad = probed(&folder, "bad*.dll");
        let good = probed(&folder, "a.dll");

        assert!(
            matches!(&bad, Err(reason) if reason.starts_with("cannot read the file: ")),
            "{bad:?}"
        );
        assert_eq!(good, Ok(Some(b"a".to_vec())));
    }

    #[test]
    fn a_missing_child_dll_keeps_its_message() {
        let folder = scratch_dir("child_dll_missing");

        assert_eq!(
            child_dll_beside(&folder.join("retax.exe")),
            Err("retax_child.dll is missing beside retax.exe".to_string())
        );
    }

    #[test]
    fn a_child_dll_that_cannot_be_checked_is_reported_with_its_cause() {
        // A NUL in the path makes the check fail with a reason other than "not found".
        let bad = child_dll_beside(Path::new("bad\0folder/retax.exe"));

        assert!(
            matches!(&bad, Err(reason) if reason.starts_with("cannot read retax_child.dll: ")),
            "{bad:?}"
        );
    }

    #[test]
    fn a_program_that_cannot_be_opened_gets_no_host_and_its_reason() {
        // The parent gives the reason, so no host is written and the child is not started.
        let folder = scratch_dir("host_unopened");
        let missing = folder.join("missing.exe");
        let reason = format!(
            "cannot read the program: {}",
            File::open(&missing).expect_err("the program is missing")
        );

        let host = write_host(&folder, &missing, &folder.join(CHILD_DLL));

        assert_eq!(host, Err(Early::NotStarted(reason)));
        assert!(!folder.join(HOST_FILE).exists(), "a host was written");
    }

    #[test]
    fn a_program_that_is_not_a_program_gets_a_host_for_the_child_to_refuse() {
        // A parse error is left to the child, which reports it. The host is written without per-thread data.
        let folder = scratch_dir("host_unparsed");
        let program = folder.join("program.exe");
        fs::write(&program, b"not a program").expect("write the program");

        let host = write_host(&folder, &program, &folder.join(CHILD_DLL));

        assert_eq!(host, Ok(folder.join(HOST_FILE)));
    }

    #[test]
    fn only_a_failed_allocation_stops_the_parent_among_the_program_errors() {
        // The parent stops for the memory, and leaves every other error to the child, which reports it as before.
        assert_eq!(
            plan_for_host(Err(LoadError::NoMemory)),
            Err(Early::NotStarted(LoadError::NoMemory.to_string()))
        );
        let others = [
            LoadError::Refused("the program is a DLL".to_string()),
            LoadError::OutOfBounds("headers"),
        ];
        for error in others {
            assert_eq!(plan_for_host(Err(error)), Ok(None));
        }
    }
}
