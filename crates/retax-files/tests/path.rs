//! The path rule: which paths are on the title drive, and where in the program's folder each one is.

use retax_files::{Route, route};

const FOLDER: &str = r"C:\folder";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn routed(path: &str) -> Route {
    route(&wide(path), &wide(FOLDER))
}

/// The route to `path` in the program's folder.
fn title(path: &str) -> Route {
    Route::Title(wide(&format!("{path}\0")))
}

#[test]
fn a_path_on_the_drive_is_in_the_folder() {
    for path in [
        r"G:\a",
        "g:/a",
        r"\\?\G:\a",
        "//?/G:/a",
        r"\\?/G:/a",
        r"\\.\G:\a",
        "//./G:/a",
        r"\??\G:\a",
    ] {
        assert_eq!(routed(path), title(r"C:\folder\a"), "{path:?}");
    }
}

#[test]
fn a_parent_step_cannot_leave_the_folder() {
    assert_eq!(routed(r"G:\..\a"), title(r"C:\folder\a"));
}

#[test]
fn the_root_of_the_drive_is_the_folder() {
    assert_eq!(routed(r"G:\"), title("C:\\folder\\"));
}

#[test]
fn any_other_path_is_left_to_windows() {
    for path in [
        r"C:\a",
        r"GG:\a",
        r"\\.\pipe\a",
        r"\\.\NUL",
        r"\\?\C:\a",
        r"\\localhost\G$\a",
        "/??/G:/a",
        "",
        "G",
    ] {
        assert_eq!(routed(path), Route::Windows, "{path:?}");
    }
}

#[test]
fn a_path_that_windows_cannot_normalize_is_refused() {
    // Longer than any path Windows can hold, so the call fails.
    let path = format!(r"G:\{}", "a".repeat(40_000));
    assert_eq!(routed(&path), Route::Refused);
}
