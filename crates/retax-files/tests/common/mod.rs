//! The title folder that the test files share, and a record of what it holds. A test file uses some of this, so the
//! unused parts are allowed.

#![allow(
    dead_code,
    clippy::expect_used,
    reason = "each test file uses some of these helpers, and they fail the test with a panic when a setup step fails"
)]

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::os::windows::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The data file at the top of the title folder. Another file of this name is beside the folder.
pub const DATA: &str = "retax-files-test-data.bin";
/// The data file in the folder `sub` of the title folder.
pub const INNER: &str = "retax-files-test-inner.bin";
/// The empty folder in the title folder.
pub const EMPTY: &str = "retax-files-test-empty";
/// A file of the title folder whose name has a letter that is not ASCII, an e with an acute accent, which the ANSI code
/// page of the test machine writes as one byte.
pub const ACCENTED: &str = "retax-files-test-caf\u{e9}.bin";

pub const DATA_BYTES: &[u8] = b"the data of the title";
pub const INNER_BYTES: &[u8] = b"the inner data of the title";
pub const ACCENTED_BYTES: &[u8] = b"the data of the accented file";
/// Of another length than `DATA_BYTES`, so that the size alone tells the two files apart.
pub const BESIDE_BYTES: &[u8] = b"the data beside the title folder, not in it";

/// Writes the title folder `root/title`, with its data files, and the other data file beside it. Returns the title
/// folder.
pub fn write_title(root: &Path) -> PathBuf {
    let title = root.join("title");
    fs::create_dir_all(title.join("sub")).expect("create the title folder");
    fs::create_dir_all(title.join(EMPTY)).expect("create the empty folder");
    fs::write(title.join(DATA), DATA_BYTES).expect("write the data file");
    fs::write(title.join(ACCENTED), ACCENTED_BYTES).expect("write the accented data file");
    fs::write(title.join("sub").join(INNER), INNER_BYTES).expect("write the inner data file");
    fs::write(root.join(DATA), BESIDE_BYTES).expect("write the file beside the title folder");
    title
}

/// The title folder of this test process, with the title drive installed on it.
pub fn title() -> &'static Path {
    static TITLE: OnceLock<PathBuf> = OnceLock::new();
    TITLE.get_or_init(|| {
        // One folder per test file, whose leftovers from an earlier run are removed first.
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(env!("CARGO_CRATE_NAME"));
        if let Err(err) = fs::remove_dir_all(&root) {
            assert_eq!(
                err.kind(),
                ErrorKind::NotFound,
                "remove the leftovers of an earlier run: {err}"
            );
        }
        let title = write_title(&root);
        retax_files::install(&title).expect("install the title drive");
        title
    })
}

/// Every file and folder under `folder`, keyed by its path relative to `folder` with `/`: its attributes, and the
/// bytes if it is a file.
pub fn snapshot(folder: &Path) -> BTreeMap<String, (u32, Option<Vec<u8>>)> {
    let mut entries = BTreeMap::new();
    let mut pending = vec![(folder.to_path_buf(), String::new())];
    while let Some((dir, relative)) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("read folder") {
            let entry = entry.expect("read folder entry");
            let name = format!("{relative}{}", entry.file_name().to_string_lossy());
            let metadata = entry.metadata().expect("read metadata");
            let bytes = if metadata.is_dir() {
                pending.push((entry.path(), format!("{name}/")));
                None
            } else {
                Some(fs::read(entry.path()).expect("read file"))
            };
            entries.insert(name, (metadata.file_attributes(), bytes));
        }
    }
    entries
}
