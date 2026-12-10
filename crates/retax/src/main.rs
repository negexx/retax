//! The `retax` command. Its code is in the `retax_child` library, which also builds `retax_child.dll` from it.

#![deny(unsafe_code)]

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    retax_child::command(&args)
}
