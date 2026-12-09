//! The `retax` command.

#![deny(unsafe_code)]

mod inspect;
mod report;
mod run;
mod stand_ins;

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::ExitCode;

use run::{RunOptions, SOFTWARE_DEVICE};

const USAGE: &str = concat!(
    "usage: retax inspect <folder> --out <file>\n",
    "       retax run [--software-device] <program>\n",
    "retax run runs the program with your full rights. It is not a sandbox.",
);

/// A command line that was read successfully.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Inspect(PathBuf, PathBuf),
    Run(PathBuf, RunOptions),
    RunChild(PathBuf, PathBuf, RunOptions),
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
        Ok(Command::Run(program, options)) => run::run_parent(&program, options),
        Ok(Command::RunChild(folder, program, options)) => {
            run::run_child(&folder, &program, options)
        }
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

/// Reads `run [--software-device] <program>`. The options come before the program, which is the one argument that is
/// not an option, and nothing follows it.
fn parse_run(rest: &[OsString]) -> Result<Command, String> {
    let mut options = RunOptions::default();
    let mut args = rest.iter();
    let program = loop {
        match args.next() {
            None => return Err("missing program".to_string()),
            Some(arg) if is_option(arg) => read_option(&mut options, arg)?,
            Some(program) => break program,
        }
    };
    if args.next().is_some() {
        return Err("too many arguments".to_string());
    }
    Ok(Command::Run(PathBuf::from(program), options))
}

/// Reads `run-child <folder> <program> [--software-device]`, where the options may come anywhere and the two paths
/// are in order. Only `run` starts it.
fn parse_run_child(rest: &[OsString]) -> Result<Command, String> {
    let mut options = RunOptions::default();
    let mut paths = Vec::new();
    for arg in rest {
        if is_option(arg) {
            read_option(&mut options, arg)?;
        } else {
            paths.push(arg);
        }
    }
    match paths.as_slice() {
        [folder, program] => Ok(Command::RunChild(
            PathBuf::from(folder),
            PathBuf::from(program),
            options,
        )),
        _ => Err("run-child needs a folder and a program".to_string()),
    }
}

/// Whether an argument is an option, which starts with `--`.
fn is_option(arg: &OsStr) -> bool {
    arg.to_string_lossy().starts_with("--")
}

/// Reads one option into `options`. Another option is one more arm here, and a repeated one is refused.
fn read_option(options: &mut RunOptions, arg: &OsStr) -> Result<(), String> {
    match arg.to_str() {
        Some(SOFTWARE_DEVICE) if options.software_device => {
            Err("--software-device given twice".to_string())
        }
        Some(SOFTWARE_DEVICE) => {
            options.software_device = true;
            Ok(())
        }
        _ => Err("unknown option".to_string()),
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
            Ok(Command::Run(
                PathBuf::from("title/game.exe"),
                RunOptions::default()
            ))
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
                PathBuf::from("game.exe"),
                RunOptions::default()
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

    /// The options with the software device chosen.
    fn software() -> RunOptions {
        RunOptions {
            software_device: true,
        }
    }

    #[test]
    fn run_takes_the_software_device_option_before_the_program() {
        assert_eq!(
            parse_command(&args(&["run", "--software-device", "game.exe"])),
            Ok(Command::Run(PathBuf::from("game.exe"), software()))
        );
    }

    #[test]
    fn run_refuses_the_software_device_option_given_twice() {
        assert_eq!(
            parse_command(&args(&[
                "run",
                "--software-device",
                "--software-device",
                "game.exe"
            ])),
            Err("--software-device given twice".to_string())
        );
    }

    #[test]
    fn run_refuses_an_option_after_the_program() {
        assert_eq!(
            parse_command(&args(&["run", "game.exe", "--software-device"])),
            Err("too many arguments".to_string())
        );
    }

    #[test]
    fn run_with_only_the_option_has_no_program() {
        assert_eq!(
            parse_command(&args(&["run", "--software-device"])),
            Err("missing program".to_string())
        );
    }

    #[test]
    fn a_near_miss_of_the_option_is_refused() {
        assert_eq!(
            parse_command(&args(&["run", "--softwre-device", "game.exe"])),
            Err("unknown option".to_string())
        );
    }

    #[test]
    fn run_child_takes_the_software_device_option_after_the_program() {
        assert_eq!(
            parse_command(&args(&[
                "run-child",
                "folder",
                "game.exe",
                "--software-device"
            ])),
            Ok(Command::RunChild(
                PathBuf::from("folder"),
                PathBuf::from("game.exe"),
                software()
            ))
        );
    }

    #[test]
    fn run_child_refuses_another_option() {
        assert_eq!(
            parse_command(&args(&["run-child", "folder", "game.exe", "--out"])),
            Err("unknown option".to_string())
        );
    }

    #[test]
    fn usage_shows_the_software_device_option() {
        assert!(USAGE.contains("retax run [--software-device] <program>"));
    }
}
