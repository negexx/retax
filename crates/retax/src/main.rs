//! The `retax` command.

#![deny(unsafe_code)]

mod inspect;
mod report;
mod run;
mod stand_ins;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = concat!(
    "usage: retax inspect <folder> --out <file>\n",
    "       retax run [--software-device] [--stop-on-missing] <program>\n",
    "--stop-on-missing starts a program with missing functions and stops it at the first one it calls. A missing imported variable is not told apart from a function, so reading one does not stop it.\n",
    "retax run runs the program with your full rights. It is not a sandbox.",
);

/// The option that runs the program on Windows' software Direct3D 12 device, not on an AMD card. `run` reads it, and
/// passes it on to the child.
const SOFTWARE_DEVICE: &str = "--software-device";

/// The option that starts a program with missing functions, and stops it at the first one that it calls.
const STOP_ON_MISSING: &str = "--stop-on-missing";

/// The options that `run` and `run-child` were given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct RunOptions {
    /// Whether the program runs on Windows' software device, not on an AMD card.
    software_device: bool,
    stop_on_missing: bool,
}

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

/// Reads `run [--software-device] [--stop-on-missing] <program>`: exactly one argument that is not an option.
fn parse_run(rest: &[OsString]) -> Result<Command, String> {
    let (words, options) = split_options(rest)?;
    match words.as_slice() {
        [] => Err("missing program".to_string()),
        [program] => Ok(Command::Run(PathBuf::from(program), options)),
        _ => Err("too many arguments".to_string()),
    }
}

/// Reads `run-child [--software-device] [--stop-on-missing] <folder> <program>`. Only `run` starts it.
fn parse_run_child(rest: &[OsString]) -> Result<Command, String> {
    let (words, options) = split_options(rest)?;
    match words.as_slice() {
        [folder, program] => Ok(Command::RunChild(
            PathBuf::from(folder),
            PathBuf::from(program),
            options,
        )),
        _ => Err("run-child needs a folder and a program".to_string()),
    }
}

/// Splits the words after `run` or `run-child` into the words that are not options, and the options. Each of the
/// options `--software-device` and `--stop-on-missing` may come once, in any position. Any other word that starts with
/// `--` is an unknown option.
fn split_options(words: &[OsString]) -> Result<(Vec<&OsString>, RunOptions), String> {
    let mut others = Vec::new();
    let mut options = RunOptions::default();
    for word in words {
        if word == SOFTWARE_DEVICE {
            if options.software_device {
                return Err("--software-device given twice".to_string());
            }
            options.software_device = true;
        } else if word == STOP_ON_MISSING {
            if options.stop_on_missing {
                return Err("--stop-on-missing given twice".to_string());
            }
            options.stop_on_missing = true;
        } else if word.to_string_lossy().starts_with("--") {
            return Err("unknown option".to_string());
        } else {
            others.push(word);
        }
    }
    Ok((others, options))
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

    /// The options with `--stop-on-missing` given.
    fn stopping() -> RunOptions {
        RunOptions {
            stop_on_missing: true,
            ..RunOptions::default()
        }
    }

    /// The options with `--software-device` given.
    fn software() -> RunOptions {
        RunOptions {
            software_device: true,
            ..RunOptions::default()
        }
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
    fn run_takes_the_option_before_the_program() {
        assert_eq!(
            parse_command(&args(&["run", "--stop-on-missing", "game.exe"])),
            Ok(Command::Run(PathBuf::from("game.exe"), stopping()))
        );
    }

    #[test]
    fn run_takes_the_option_after_the_program() {
        assert_eq!(
            parse_command(&args(&["run", "game.exe", "--stop-on-missing"])),
            Ok(Command::Run(PathBuf::from("game.exe"), stopping()))
        );
    }

    #[test]
    fn run_refuses_the_option_given_twice() {
        assert_eq!(
            parse_command(&args(&[
                "run",
                "--stop-on-missing",
                "game.exe",
                "--stop-on-missing",
            ])),
            Err("--stop-on-missing given twice".to_string())
        );
    }

    #[test]
    fn run_with_only_the_option_is_missing_a_program() {
        assert_eq!(
            parse_command(&args(&["run", "--stop-on-missing"])),
            Err("missing program".to_string())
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
    fn run_child_takes_the_option_after_its_program() {
        assert_eq!(
            parse_command(&args(&[
                "run-child",
                "folder",
                "game.exe",
                "--stop-on-missing",
            ])),
            Ok(Command::RunChild(
                PathBuf::from("folder"),
                PathBuf::from("game.exe"),
                stopping()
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

    #[test]
    fn run_takes_the_software_device_option_before_the_program() {
        assert_eq!(
            parse_command(&args(&["run", "--software-device", "game.exe"])),
            Ok(Command::Run(PathBuf::from("game.exe"), software()))
        );
    }

    #[test]
    fn run_takes_the_software_device_option_after_the_program() {
        assert_eq!(
            parse_command(&args(&["run", "game.exe", "--software-device"])),
            Ok(Command::Run(PathBuf::from("game.exe"), software()))
        );
    }

    #[test]
    fn run_refuses_the_software_device_option_given_twice() {
        assert_eq!(
            parse_command(&args(&[
                "run",
                "--software-device",
                "game.exe",
                "--software-device",
            ])),
            Err("--software-device given twice".to_string())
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
    fn run_child_takes_the_software_device_option_after_its_program() {
        assert_eq!(
            parse_command(&args(&[
                "run-child",
                "folder",
                "game.exe",
                "--software-device",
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
        assert!(USAGE.contains("retax run [--software-device] [--stop-on-missing] <program>"));
    }
}
