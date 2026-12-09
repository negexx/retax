use std::fmt;

/// Why `parse` rejected an input. Messages name a structure and an offset, never file contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeError {
    /// A read, or a section's raw data, extends past the end of the input.
    Truncated { what: &'static str, offset: u64 },
    /// A signature field does not match.
    BadSignature { what: &'static str },
    /// The COFF machine type is not x64.
    UnsupportedMachine(u16),
    /// The optional header magic is not PE32+.
    NotPe32Plus(u16),
    /// An RVA does not map into the image.
    RvaOutOfBounds { what: &'static str, rva: u32 },
    /// A virtual address is below the image base or too far above it.
    VaOutOfBounds { what: &'static str, va: u64 },
    /// A name has no NUL within its mapped range and the name limit.
    UnterminatedName { what: &'static str, rva: u32 },
    /// A count is over a parser limit.
    TooMany { what: &'static str, limit: u32 },
    /// Sizes or counts in a structure are inconsistent.
    Malformed { what: &'static str },
    /// A valid structure that this parser does not handle.
    Unsupported { what: &'static str },
}

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { what, offset } => {
                write!(f, "truncated {what} at offset {offset:#x}")
            }
            Self::BadSignature { what } => write!(f, "bad {what} signature"),
            Self::UnsupportedMachine(machine) => {
                write!(f, "unsupported machine {machine:#06x}")
            }
            Self::NotPe32Plus(magic) => {
                write!(f, "optional header magic {magic:#06x} is not PE32+")
            }
            Self::RvaOutOfBounds { what, rva } => {
                write!(f, "{what} RVA {rva:#x} is outside the image")
            }
            Self::VaOutOfBounds { what, va } => {
                write!(f, "{what} VA {va:#x} is outside the image")
            }
            Self::UnterminatedName { what, rva } => {
                write!(f, "unterminated {what} at RVA {rva:#x}")
            }
            Self::TooMany { what, limit } => write!(f, "too many {what} (limit {limit})"),
            Self::Malformed { what } => write!(f, "malformed {what}"),
            Self::Unsupported { what } => write!(f, "unsupported {what}"),
        }
    }
}

impl std::error::Error for PeError {}

#[cfg(test)]
mod tests {
    use super::PeError;

    #[test]
    fn messages_name_the_structure_and_offset() {
        let cases = [
            (
                PeError::Truncated {
                    what: "DOS header",
                    offset: 0x3C,
                },
                "truncated DOS header at offset 0x3c",
            ),
            (PeError::BadSignature { what: "NT" }, "bad NT signature"),
            (
                PeError::UnsupportedMachine(0x14C),
                "unsupported machine 0x014c",
            ),
            (
                PeError::NotPe32Plus(0x10B),
                "optional header magic 0x010b is not PE32+",
            ),
            (
                PeError::RvaOutOfBounds {
                    what: "import",
                    rva: 0x2000,
                },
                "import RVA 0x2000 is outside the image",
            ),
            (
                PeError::VaOutOfBounds {
                    what: "TLS callback",
                    va: 0x10,
                },
                "TLS callback VA 0x10 is outside the image",
            ),
            (
                PeError::UnterminatedName {
                    what: "import name",
                    rva: 0x3000,
                },
                "unterminated import name at RVA 0x3000",
            ),
            (
                PeError::TooMany {
                    what: "sections",
                    limit: 96,
                },
                "too many sections (limit 96)",
            ),
            (
                PeError::Malformed {
                    what: "optional header",
                },
                "malformed optional header",
            ),
            (
                PeError::Unsupported {
                    what: "delay import",
                },
                "unsupported delay import",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn error_implements_std_error() {
        let error = PeError::BadSignature { what: "DOS" };
        let _: &dyn std::error::Error = &error;
    }
}
