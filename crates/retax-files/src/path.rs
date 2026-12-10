//! The path rule of the title drive. A path is on the drive when it starts with `G:`, in either case, after an optional
//! prefix: `\\?\` or `\\.\` with `\` or `/` in any mix, or `\??\`. Windows normalizes it, so that `..` cannot go above
//! the root of the drive, and what follows `G:\` is a path in the program's folder.

use std::ptr::null_mut;

use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;

const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const QUESTION: u16 = b'?' as u16;
const DOT: u16 = b'.' as u16;

/// How many units settle whether a path is on the drive: the four of a prefix, and the two of `G:`.
const START: usize = 4 + 2;

/// Where a path leads.
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    /// Not on the title drive: Windows gets the path unchanged.
    Windows,
    /// On the title drive: the path in the program's folder, ending with a NUL.
    Title(Vec<u16>),
    /// On the title drive, but with no path in the folder.
    Refused,
}

/// Where `path` leads. `path` has no NUL, and `folder`, the program's folder, is absolute and has no `\` at its end.
#[must_use]
pub fn route(path: &[u16], folder: &[u16]) -> Route {
    let path = without_prefix(path);
    if after_drive(path).is_none() {
        return Route::Windows;
    }
    in_folder(path, folder).map_or(Route::Refused, Route::Title)
}

/// Whether the path at `path` is on the drive, as `route` decides it. A null path is not. At most `START` units are
/// read, and nothing is allocated.
///
/// # Safety
///
/// `path` must be null, or point to a string that ends with a NUL or has at least `START` units.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the stand-ins, not yet written, call it")
)]
pub(crate) unsafe fn on_title_drive(path: *const u16) -> bool {
    if path.is_null() {
        return false;
    }
    let mut start = [0; START];
    for (index, unit) in start.iter_mut().enumerate() {
        // SAFETY: no NUL came before `index`, which is below `START`, so the caller says that the unit is there. The
        // read does not assume alignment.
        *unit = unsafe { path.wrapping_add(index).read_unaligned() };
        if *unit == 0 {
            break;
        }
    }
    after_drive(without_prefix(&start)).is_some()
}

/// `on_title_drive` for a path of bytes. The units that decide are ASCII, which every code page writes the same way.
///
/// # Safety
///
/// `path` must be null, or point to a string that ends with a NUL or has at least `START` bytes.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the stand-ins, not yet written, call it")
)]
pub(crate) unsafe fn on_title_drive_narrow(path: *const u8) -> bool {
    if path.is_null() {
        return false;
    }
    let mut start = [0; START];
    for (index, unit) in start.iter_mut().enumerate() {
        // SAFETY: no NUL came before `index`, which is below `START`, so the caller says that the byte is there.
        *unit = u16::from(unsafe { path.wrapping_add(index).read() });
        if *unit == 0 {
            break;
        }
    }
    after_drive(without_prefix(&start)).is_some()
}

/// `path` without one leading prefix: `\\?\` or `\\.\`, with `\` or `/` in any mix, or `\??\`.
fn without_prefix(path: &[u16]) -> &[u16] {
    match path {
        [first, second, mark, last, rest @ ..]
            if is_separator(*first)
                && is_separator(*second)
                && (*mark == QUESTION || *mark == DOT)
                && is_separator(*last) =>
        {
            rest
        }
        [BACKSLASH, QUESTION, QUESTION, BACKSLASH, rest @ ..] => rest,
        _ => path,
    }
}

/// Whether `unit` is `\` or `/`.
fn is_separator(unit: u16) -> bool {
    unit == BACKSLASH || unit == SLASH
}

/// What follows the `G:` or `g:` that `path` starts with, if it starts so.
fn after_drive(path: &[u16]) -> Option<&[u16]> {
    match path {
        [drive, colon, rest @ ..]
            if (*drive == u16::from(b'G') || *drive == u16::from(b'g'))
                && *colon == u16::from(b':') =>
        {
            Some(rest)
        }
        _ => None,
    }
}

/// The path in `folder` of `path`, which starts with `G:`, ending with a NUL. None if Windows cannot normalize it, or
/// makes of it a path that is not under `G:\`, as it does of a device name.
fn in_folder(path: &[u16], folder: &[u16]) -> Option<Vec<u16>> {
    let full = full_path(path)?;
    let tail = after_drive(&full)?.strip_prefix(&[BACKSLASH])?;
    Some([folder, &[BACKSLASH], tail, &[0]].concat())
}

/// `path` as `GetFullPathNameW` normalizes it, without a NUL.
fn full_path(path: &[u16]) -> Option<Vec<u16>> {
    let path = [path, &[0]].concat();
    // SAFETY: `path` ends with a NUL, and a null buffer of length 0 asks for the size.
    let size = unsafe { GetFullPathNameW(path.as_ptr(), 0, null_mut(), null_mut()) };
    let mut full = vec![0; usize::try_from(size).ok()?];
    // SAFETY: `path` ends with a NUL, and `full` has room for `size` units.
    let length = unsafe { GetFullPathNameW(path.as_ptr(), size, full.as_mut_ptr(), null_mut()) };
    // A failure gives 0. Success gives the length without the NUL, which is below `size`. Anything else asks for a
    // larger buffer, which happens if the working folder of the drive changed between the two calls.
    if length == 0 || length >= size {
        return None;
    }
    full.truncate(usize::try_from(length).ok()?);
    Some(full)
}

#[cfg(test)]
mod tests {
    use std::ptr::null;

    use super::*;

    /// Paths on the title drive, and paths that are not.
    const ON_DRIVE: [&str; 11] = [
        r"G:\a",
        "g:/a",
        r"\\?\G:\a",
        "G:a",
        r"G:\..\a",
        r"G:\",
        "//?/G:/a",
        r"\\?/G:/a",
        r"\\.\G:\a",
        "//./G:/a",
        r"\??\G:\a",
    ];
    const NOT_ON_DRIVE: [&str; 9] = [
        r"C:\a",
        r"GG:\a",
        r"\\.\pipe\a",
        r"\\.\NUL",
        r"\\?\C:\a",
        r"\\localhost\G$\a",
        "/??/G:/a",
        "",
        "G",
    ];

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn the_checks_of_a_pointer_agree_with_the_route() {
        let folder = wide(r"C:\folder");
        let cases = ON_DRIVE
            .map(|path| (path, true))
            .into_iter()
            .chain(NOT_ON_DRIVE.map(|path| (path, false)));
        for (path, on_drive) in cases {
            let routed = route(&wide(path), &folder) != Route::Windows;
            let units: Vec<u16> = path.encode_utf16().chain([0]).collect();
            let bytes: Vec<u8> = path.bytes().chain([0]).collect();
            // SAFETY: `units` ends with a NUL.
            let from_units = unsafe { on_title_drive(units.as_ptr()) };
            // SAFETY: `bytes` ends with a NUL.
            let from_bytes = unsafe { on_title_drive_narrow(bytes.as_ptr()) };
            assert_eq!(routed, on_drive, "route of {path:?}");
            assert_eq!(from_units, on_drive, "wide check of {path:?}");
            assert_eq!(from_bytes, on_drive, "narrow check of {path:?}");
        }
    }

    #[test]
    fn a_null_path_is_not_on_the_drive() {
        // SAFETY: a null path is one the check accepts.
        assert!(!unsafe { on_title_drive(null()) });
        // SAFETY: a null path is one the check accepts.
        assert!(!unsafe { on_title_drive_narrow(null()) });
    }

    #[test]
    fn six_units_settle_the_answer() {
        // No NUL follows the sixth unit, so a read past it would leave the array.
        let units: [u16; 6] = [0x5C, 0x5C, 0x3F, 0x5C, 0x47, 0x3A];
        let bytes: [u8; 6] = *br"\\?\G:";
        // SAFETY: the check reads at most 6 units, and `units` has 6.
        assert!(unsafe { on_title_drive(units.as_ptr()) });
        // SAFETY: the check reads at most 6 bytes, and `bytes` has 6.
        assert!(unsafe { on_title_drive_narrow(bytes.as_ptr()) });
    }
}
