//! Runs a program in a child process and reports how it ended.

use std::env;
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitCode};
use std::thread;
use std::time::Duration;

use retax_loader::{LoadError, Loaded, load, quiet_crash_dialogs};

use crate::inspect::{MAX_FILE_LEN, TOO_LARGE};
use crate::stand_ins;

/// The file in the run folder where the child records what it did.
const STATUS_FILE: &str = "status";

/// The most of the status file that is read. The child writes two short lines, so a longer file is cut here.
const STATUS_LIMIT: u64 = 4096;

/// The removal of the run folder is tried this many times, with `REMOVE_WAIT` between tries. A child's helper DLL can
/// stay mapped for a moment after the child exits.
const REMOVE_TRIES: u32 = 50;
const REMOVE_WAIT: Duration = Duration::from_millis(100);

/// How a program ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The program returned this value from its entry point.
    Returned(u32),
    /// The program ended on its own with this exit code, and did not crash.
    EndedItself(u32),
    /// The program crashed with this exception code.
    Crashed(u32),
    /// The child crashed with this exception code before it wrote `loaded`, so the program never started.
    ChildCrashed(u32),
    /// The program never started.
    NotLoaded,
}

/// Decides how a program ended, from the child's status file and its exit code.
///
/// The first `returned N` line whose `N` is a u32 is the program's result, but only when the child exits with
/// 0. With any other exit code, a crash code makes the outcome `Crashed`, and any other code means the program
/// ended itself. A crash code is `0xC000_0000` or more (an NTSTATUS exception), or one of `0x8000_0001` to
/// `0x8000_0004` (a guard page, a misalignment, a breakpoint or a single step). A missing exit code is a crash
/// too. Only a line that a newline ends counts, since a status read that the cap cut short can end in the middle
/// of a line. Without a `returned` line, a `loaded` line means the program started and then ended, and its exit code
/// decides as above. With neither line, the program never started: a crash code makes the outcome `ChildCrashed`,
/// and any other code leaves it `NotLoaded`.
pub fn classify(status: &str, exit_code: Option<i32>) -> Outcome {
    let code = exit_code.map_or(u32::MAX, i32::cast_unsigned);
    // The text up to the last newline. A line that the cap cut short has no newline after it, so it is left out.
    let complete = status.rsplit_once('\n').map_or("", |(lines, _)| lines);
    let returned = complete
        .lines()
        .find_map(|line| line.strip_prefix("returned ")?.parse::<u32>().ok());
    if let (Some(0), Some(value)) = (exit_code, returned) {
        return Outcome::Returned(value);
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

/// Runs `program` in a child process and reports how it ended. A program that is not a file, or that is in the temp
/// folder, is reported before any child starts.
pub fn run_parent(program: &Path) -> ExitCode {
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
    match run_in_folder(program) {
        Ok(outcome) => report(&outcome),
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(1)
        }
    }
}

/// Whether the program's folder is the temp folder, where retax makes its run folders. The two folders are
/// compared as canonical paths. If either one cannot be canonicalized, both are compared as given. A bare file
/// name is in the working folder.
fn in_temp_folder(program: &Path) -> bool {
    let folder = match program.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let temp = env::temp_dir();
    match (fs::canonicalize(folder), fs::canonicalize(&temp)) {
        (Ok(folder), Ok(temp)) => folder == temp,
        _ => folder == temp.as_path(),
    }
}

/// Creates a run folder, runs the child in it, reads what the child recorded and removes the folder. The folder is
/// removed even when the child cannot start, so no run leaves one behind.
fn run_in_folder(program: &Path) -> Result<Outcome, String> {
    let folder = create_run_folder()?;
    let child = run_child_process(&folder, program);
    let status = File::open(folder.join(STATUS_FILE)).map_or_default(read_status);
    let removed = remove_run_folder(&folder);
    let code = child.map_err(|err| format!("cannot start the program: {err}"))?;
    if !removed {
        return Err("cannot remove the run folder".to_string());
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

/// Starts `retax run-child` on `program` with `folder` as its run folder, and waits for it. Returns its exit code. A
/// child with no exit code gives `None`, which `classify` reads as a crash.
fn run_child_process(folder: &Path, program: &Path) -> io::Result<Option<i32>> {
    let status = Command::new(env::current_exe()?)
        .arg("run-child")
        .arg(folder)
        .arg(program)
        .status()?;
    Ok(status.code())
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
/// has returned. It exits with 3 when the program cannot be read or loaded, and with 1 for any other failure.
pub fn run_child(folder: &Path, program: &Path) -> ExitCode {
    quiet_crash_dialogs();
    match child_steps(folder, program) {
        Ok(()) => ExitCode::SUCCESS,
        Err(stop) => {
            for line in stop.text.lines() {
                eprintln!("error: {line}");
            }
            ExitCode::from(stop.code)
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
fn child_steps(folder: &Path, program: &Path) -> Result<(), Stop> {
    let mut status = File::create_new(folder.join(STATUS_FILE)).map_err(|err| Stop {
        code: 1,
        text: format!("cannot create the status file: {err}"),
    })?;
    let loaded = load_program(program, folder).map_err(|text| Stop { code: 3, text })?;
    record(&mut status, "loaded")?;
    let returned = run_program(loaded).map_err(|err| Stop {
        code: 1,
        text: err.to_string(),
    })?;
    record(&mut status, format!("returned {returned}"))?;
    Ok(())
}

/// Runs `loaded` and returns what its entry point returns. This is the one place in retax where a program's code is
/// called. It runs in the child process, which exists only to run the program, so a program that corrupts it costs only
/// the child.
#[allow(
    unsafe_code,
    reason = "the child process exists to run the program, and is expendable"
)]
fn run_program(loaded: Loaded) -> Result<u32, LoadError> {
    // SAFETY: `loaded` came from `load`, which checked that the program's routines and entry point lie in executable memory
    // of its image. retax cannot check what the program's code does, or that its routines meet the contract of
    // `forward_thread_events`. That is accepted on purpose: `retax run` runs the program with the user's full rights, and
    // this call runs only in the child process, which can be lost.
    unsafe { loaded.run() }
}

/// Reads the program and loads it with the stand-ins. The helper DLL, if the program needs one, goes into `folder`. The
/// error is the text to print, which has one line for each problem.
fn load_program(program: &Path, folder: &Path) -> Result<Loaded, String> {
    let file = File::open(program).map_err(|err| format!("cannot read the program: {err}"))?;
    let bytes = read_limited(file, MAX_FILE_LEN)?;
    load(&bytes, &stand_ins::table(), folder).map_err(|err| err.to_string())
}

/// Reads at most `max_len` bytes from `reader`. Longer input is refused with `TOO_LARGE`. The read stops one byte past
/// the limit, so an endless input is never read in full.
fn read_limited(reader: impl Read, max_len: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(max_len.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot read the program: {err}"))?;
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

/// Writes one line to the status file. A failed write stops the child with exit code 1.
fn record(status: &mut File, line: impl Display) -> Result<(), Stop> {
    writeln!(status, "{line}").map_err(|err| Stop {
        code: 1,
        text: format!("cannot write the status file: {err}"),
    })
}

#[cfg(test)]
mod tests {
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
        assert_eq!(read_limited(&b"0123"[..], 4), Ok(b"0123".to_vec()));
    }

    #[test]
    fn input_one_byte_past_the_limit_is_refused() {
        assert_eq!(read_limited(&b"01234"[..], 4), Err(TOO_LARGE.to_string()));
    }

    #[test]
    fn endless_input_is_cut_off_one_byte_past_the_limit() {
        assert_eq!(
            read_limited(std::io::repeat(7), 4),
            Err(TOO_LARGE.to_string())
        );
    }
}
