//! The `retax` command.

#![forbid(unsafe_code)]

mod inspect;
mod report;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: retax inspect <folder> --out <file>";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match parse_inspect(&args) {
        Ok((folder, out)) => match inspect::run(&folder, &out) {
            Ok(count) => {
                println!("inspected {count} files");
                ExitCode::SUCCESS
            }
            Err(message) => {
                eprintln!("error: {message}");
                ExitCode::from(1)
            }
        },
        Err(message) => {
            eprintln!("error: {message}\n{USAGE}");
            ExitCode::from(2)
        }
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
