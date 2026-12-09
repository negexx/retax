//! Runs a program in a child process and reports how it ended.

#![allow(
    dead_code,
    reason = "classify is only called by the tests until run_parent uses it in the next step"
)]

use std::path::Path;
use std::process::ExitCode;

/// How a program ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The program returned this value from its entry point.
    Returned(u32),
    /// The program ended on its own with this exit code, and did not crash.
    EndedItself(u32),
    /// The program crashed with this exception code.
    Crashed(u32),
    /// The program never started.
    NotLoaded,
}

/// Decides how a program ended, from the child's status file and its exit code.
///
/// The first `returned N` line whose `N` is a u32 is the program's result. A `loaded` line without
/// one means the program started and then ended. Its exit code is a crash when it is `0xC000_0000`
/// or more (an NTSTATUS exception), or `0x8000_0003` (a breakpoint). A missing exit code is a crash
/// too. With no `loaded` line, the program never started.
pub fn classify(status: &str, exit_code: Option<i32>) -> Outcome {
    let returned = status
        .lines()
        .find_map(|line| line.strip_prefix("returned ")?.parse::<u32>().ok());
    if let Some(value) = returned {
        return Outcome::Returned(value);
    }
    if !status.lines().any(|line| line == "loaded") {
        return Outcome::NotLoaded;
    }
    let code = exit_code.map_or(u32::MAX, i32::cast_unsigned);
    if code >= 0xC000_0000 || code == 0x8000_0003 {
        Outcome::Crashed(code)
    } else {
        Outcome::EndedItself(code)
    }
}

/// Runs `program` in a child process. Not written yet: the next step adds it.
pub fn run_parent(_program: &Path) -> ExitCode {
    eprintln!("error: retax run is not available yet");
    ExitCode::from(1)
}

/// The child half of `retax run`. Not written yet: the next step adds it.
pub fn run_child(_folder: &Path, _program: &Path) -> ExitCode {
    eprintln!("error: retax run-child is not available yet");
    ExitCode::from(1)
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
        assert_eq!(classify("returned 7\n", None), Outcome::Returned(7));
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
}
