//! The `retax` command.

#![forbid(unsafe_code)]

mod inspect;
mod report;
mod run;
mod stand_ins;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = concat!(
    "usage: retax inspect <folder> --out <file>\n",
    "       retax run <program>\n",
    "retax run runs the program with your full rights. It is not a sandbox.",
);

/// A command line that was read successfully.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Inspect(PathBuf, PathBuf),
    Run(PathBuf),
    RunChild(PathBuf, PathBuf),
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match parse_command(&args) {
        Ok(Command::Inspect(folder, out)) => match inspect::run(&folder, &out) {
            Ok(count) => {
                println!("inspected {count} files");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("error: {message}");
                ExitCode::from(1)
            }
        },
        Ok(Command::Run(program)) => run::run_parent(&program),
        Ok(Command::RunChild(folder, program)) => run::run_child(&folder, &program),
        Err(message) => {
            eprintln!("error: {message}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// Reads the command line. `run` and `run-child` are read here, and anything else goes to
/// `parse_inspect`, which is unchanged.
fn parse_command(args: &[OsString]) -> Result<Command, String> {
    match args.split_first() {
        Some((command, rest)) if command == "run" => parse_run(rest),
        Some((command, rest)) if command == "run-child" => parse_run_child(rest),
        _ => parse_inspect(args).map(|(folder, out)| Command::Inspect(folder, out)),
    }
}

/// Reads `run <program>`: exactly one argument, and it is not an option.
fn parse_run(rest: &[OsString]) -> Result<Command, String> {
    match rest {
        [] => Err("missing program".to_string()),
        [program] if program.to_string_lossy().starts_with("--") => {
            Err("unknown option".to_string())
        }
        [program] => Ok(Command::Run(PathBuf::from(program))),
        _ => Err("too many arguments".to_string()),
    }
}

/// Reads `run-child <folder> <program>`. Only `run` starts it.
fn parse_run_child(rest: &[OsString]) -> Result<Command, String> {
    match rest {
        [folder, program] => Ok(Command::RunChild(
            PathBuf::from(folder),
            PathBuf::from(program),
        )),
        _ => Err("run-child needs a folder and a program".to_string()),
    }
}

/// Reads `inspect <folder> --out <file>`, with `--out` in either position.
fn parse_inspect(args: &[OsString]) -> Result<(PathBuf, PathBuf), String> {
    let Some((command, rest)) = args.split_first() else {
        return Err("missing command".to_string());
    };
    if command != "inspect" {
        return Err("unknown command".to_string());
    }
    let mut folder = None;
    let mut out = None;
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        if arg == "--out" {
            if out.is_some() {
                return Err("--out given twice".to_string());
            }
            let file = rest.next().ok_or("--out needs a file")?;
            out = Some(PathBuf::from(file));
        } else if arg.to_string_lossy().starts_with("--") {
            return Err("unknown option".to_string());
        } else if folder.is_some() {
            return Err("too many arguments".to_string());
        } else {
            folder = Some(PathBuf::from(arg));
        }
    }
    match (folder, out) {
        (Some(folder), Some(out)) => Ok((folder, out)),
        (None, _) => Err("missing folder".to_string()),
        (Some(_), None) => Err("missing --out".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn run_takes_one_program() {
        assert_eq!(
            parse_command(&args(&["run", "title/game.exe"])),
            Ok(Command::Run(PathBuf::from("title/game.exe")))
        );
    }

    #[test]
    fn run_without_a_program_is_refused() {
        assert_eq!(
            parse_command(&args(&["run"])),
            Err("missing program".to_string())
        );
    }

    #[test]
    fn run_with_two_programs_is_refused() {
        assert_eq!(
            parse_command(&args(&["run", "a.exe", "b.exe"])),
            Err("too many arguments".to_string())
        );
    }

    #[test]
    fn run_with_an_option_is_refused() {
        assert_eq!(
            parse_command(&args(&["run", "--out"])),
            Err("unknown option".to_string())
        );
    }

    #[test]
    fn run_child_takes_a_folder_and_a_program() {
        assert_eq!(
            parse_command(&args(&["run-child", "folder", "game.exe"])),
            Ok(Command::RunChild(
                PathBuf::from("folder"),
                PathBuf::from("game.exe")
            ))
        );
    }

    #[test]
    fn run_child_with_one_argument_is_refused() {
        assert_eq!(
            parse_command(&args(&["run-child", "folder"])),
            Err("run-child needs a folder and a program".to_string())
        );
    }

    #[test]
    fn inspect_is_read_as_before() {
        assert_eq!(
            parse_command(&args(&["inspect", "folder", "--out", "report.json"])),
            Ok(Command::Inspect(
                PathBuf::from("folder"),
                PathBuf::from("report.json")
            ))
        );
    }

    #[test]
    fn an_unknown_command_is_still_an_inspect_error() {
        assert_eq!(
            parse_command(&args(&["nope"])),
            Err("unknown command".to_string())
        );
    }
}
