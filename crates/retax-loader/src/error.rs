//! The errors that `retax-loader` returns. Messages name what failed and never contain file paths or
//! file contents.

#![forbid(unsafe_code)]

use std::fmt;

use retax_pe::PeError;

/// Why a program could not be loaded, or why the helper DLL could not be written or loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// The bytes are not a PE image that the parser accepts.
    Parse(PeError),
    /// The program or its request is refused, for the given reason.
    Refused(String),
    /// A table or range points outside the program's memory. The name is the structure.
    OutOfBounds(&'static str),
    /// Imports with no stand-in and no system library entry, as `library symbol` pairs.
    MissingImports(Vec<String>),
    /// A Windows call failed with this error code.
    Windows { call: &'static str, code: u32 },
    /// The per-thread data could not be written or set up.
    Helper(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(error) => write!(f, "not a supported program: {error}"),
            Self::Refused(reason) => write!(f, "refused: {reason}"),
            Self::OutOfBounds(what) => {
                write!(f, "refused: {what} lies outside the program's memory")
            }
            Self::MissingImports(entries) => {
                let lines: Vec<String> = entries
                    .iter()
                    .map(|entry| format!("missing import {entry}"))
                    .collect();
                f.write_str(&lines.join("\n"))
            }
            Self::Windows { call, code } => write!(f, "{call} failed with Windows error {code}"),
            Self::Helper(message) => write!(f, "per-thread data: {message}"),
        }
    }
}

impl std::error::Error for LoadError {}

#[cfg(test)]
mod tests {
    use super::LoadError;
    use retax_pe::PeError;

    #[test]
    fn messages_are_the_planned_text() {
        let cases = [
            (
                LoadError::Parse(PeError::BadSignature { what: "DOS" }),
                "not a supported program: bad DOS signature",
            ),
            (
                LoadError::Refused("the program is a DLL".to_string()),
                "refused: the program is a DLL",
            ),
            (
                LoadError::OutOfBounds("headers"),
                "refused: headers lies outside the program's memory",
            ),
            (
                LoadError::MissingImports(vec![
                    "a.dll Answer".to_string(),
                    "b.dll ordinal 7".to_string(),
                ]),
                "missing import a.dll Answer\nmissing import b.dll ordinal 7",
            ),
            (
                LoadError::Windows {
                    call: "VirtualAlloc",
                    code: 8,
                },
                "VirtualAlloc failed with Windows error 8",
            ),
            (
                LoadError::Helper("Windows did not assign a slot".to_string()),
                "per-thread data: Windows did not assign a slot",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn error_implements_std_error() {
        let error = LoadError::Refused(String::new());
        let _: &dyn std::error::Error = &error;
    }
}
