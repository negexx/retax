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
    /// A problem in the DLL named `module`, which is its import name. Display prints every line of `error`'s text,
    /// each prefixed with `{module}: `. The name is printed as given: the code that builds this value escapes it first.
    InModule {
        module: String,
        error: Box<LoadError>,
    },
    /// Several problems, one after another. Display prints each error's text, joined with a single newline.
    Several(Vec<LoadError>),
    /// The start routine of the DLL named `module` reported failure. Display prints the name as given: the code that
    /// builds this value escapes it first.
    StartFailed(String),
    /// The memory for the program's image could not be allocated. Unlike `Refused`, this says nothing about the program.
    NoMemory,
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
            Self::InModule { module, error } => {
                let lines: Vec<String> = error
                    .to_string()
                    .lines()
                    .map(|line| format!("{module}: {line}"))
                    .collect();
                f.write_str(&lines.join("\n"))
            }
            Self::Several(errors) => {
                let texts: Vec<String> = errors.iter().map(ToString::to_string).collect();
                f.write_str(&texts.join("\n"))
            }
            Self::StartFailed(module) => {
                write!(f, "the start routine of {module} reported failure")
            }
            Self::NoMemory => {
                f.write_str("the memory for the program's image could not be allocated")
            }
        }
    }
}

impl std::error::Error for LoadError {}

/// Gives `Ok(())` for no errors, the error itself, unchanged, for exactly one, and `Err(Several(errors))`, with all
/// of them in order, for more.
pub(crate) fn combine(mut errors: Vec<LoadError>) -> Result<(), LoadError> {
    if errors.len() > 1 {
        return Err(LoadError::Several(errors));
    }
    match errors.pop() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{LoadError, combine};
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
            (
                LoadError::InModule {
                    module: "a.dll".to_string(),
                    error: Box::new(LoadError::MissingImports(vec![
                        "k.dll F".to_string(),
                        "k.dll ordinal 3".to_string(),
                    ])),
                },
                "a.dll: missing import k.dll F\na.dll: missing import k.dll ordinal 3",
            ),
            (
                LoadError::InModule {
                    module: "b.dll".to_string(),
                    error: Box::new(LoadError::Refused("the file is not a DLL".to_string())),
                },
                "b.dll: refused: the file is not a DLL",
            ),
            (
                LoadError::Several(vec![
                    LoadError::InModule {
                        module: "a.dll".to_string(),
                        error: Box::new(LoadError::MissingImports(vec![
                            "k.dll F".to_string(),
                            "k.dll ordinal 3".to_string(),
                        ])),
                    },
                    LoadError::OutOfBounds("headers"),
                ]),
                "a.dll: missing import k.dll F\na.dll: missing import k.dll ordinal 3\nrefused: headers lies outside the program's memory",
            ),
            (
                LoadError::StartFailed("fail.dll".to_string()),
                "the start routine of fail.dll reported failure",
            ),
            (
                LoadError::NoMemory,
                "the memory for the program's image could not be allocated",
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

    #[test]
    fn the_new_variants_implement_std_error() {
        let in_module = LoadError::InModule {
            module: "a.dll".to_string(),
            error: Box::new(LoadError::Refused(String::new())),
        };
        let several = LoadError::Several(Vec::new());
        let start = LoadError::StartFailed("a.dll".to_string());
        for error in [&in_module, &several, &start] {
            let _: &dyn std::error::Error = error;
        }
    }

    #[test]
    fn combine_gives_ok_for_none_the_error_itself_for_one_and_several_for_more() {
        assert_eq!(combine(Vec::new()), Ok(()));
        let one = LoadError::Refused("one".to_string());
        assert_eq!(combine(vec![one.clone()]), Err(one));
        let two = vec![
            LoadError::Refused("one".to_string()),
            LoadError::OutOfBounds("headers"),
        ];
        assert_eq!(combine(two.clone()), Err(LoadError::Several(two)));
    }
}
