//! The storage file object: a heap block that begins with a pointer to a method table of its own. It holds one file
//! open until the program gives back the last reference.

use std::ffi::c_void;
use std::os::windows::io::OwnedHandle;
use std::sync::atomic::{AtomicU32, Ordering, fence};

use crate::{Interface, METHODS, Table, counted_up, stop_at};

/// The object the program holds a pointer to.
#[repr(C)]
struct FileObject {
    table: &'static Table,
    refs: AtomicU32,
    handle: OwnedHandle,
}

impl Interface for FileObject {
    const NAME: &'static str = "IDStorageFile";
}

static FILE_TABLE: Table = {
    let mut methods: [*const (); METHODS] = stops!(FileObject; [0] 1 2 4 8 16 32);
    // Source: assumed from PC `IUnknown`, positions 1 and 2.
    methods[1] = add_ref as *const ();
    methods[2] = release as *const ();
    Table(methods)
};

/// Makes a file object that owns `handle`, with one reference, and gives the pointer the program gets.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "only the tests make a file object so far")
)]
fn new_file_object(handle: OwnedHandle) -> *mut c_void {
    let object = Box::new(FileObject {
        table: &FILE_TABLE,
        refs: AtomicU32::new(1),
        handle,
    });
    Box::into_raw(object).cast()
}

/// Position 1, `AddRef`: takes a reference and gives the new count.
///
/// # Safety
///
/// `this` must be a live object that `new_file_object` made.
unsafe extern "system" fn add_ref(this: *const FileObject) -> u32 {
    // SAFETY: the caller gives a live object. Only the counter is borrowed, and it is atomic.
    let refs = unsafe { &(*this).refs };
    // The relaxed increment is enough: the caller already holds a reference, so nothing can free the object meanwhile.
    counted_up(refs)
}

/// Position 2, `Release`: gives a reference back, frees the object with the last one and gives the new count. Freeing
/// the object closes its file.
///
/// # Safety
///
/// `this` must be a live object that `new_file_object` made, and the caller gives up one reference it holds.
unsafe extern "system" fn release(this: *mut FileObject) -> u32 {
    // SAFETY: the caller gives a live object. Only the counter is borrowed, and it is atomic.
    let refs = unsafe { &(*this).refs };
    // Release, so that what this thread did with the object is visible to the thread that frees it. A count at
    // `u32::MAX` is not taken down, so an object whose count saturated is never freed.
    match refs.try_update(Ordering::Release, Ordering::Relaxed, |count| {
        (count != u32::MAX).then_some(count.wrapping_sub(1))
    }) {
        Ok(before) => {
            if before == 1 {
                // Acquire, to see what every other thread did before giving its reference back.
                fence(Ordering::Acquire);
                // SAFETY: `new_file_object` made this pointer with `Box::into_raw`. This was the last reference, so
                // no other thread uses the object, and nothing here uses `this` or `refs` afterwards.
                drop(unsafe { Box::from_raw(this) });
            }
            before.wrapping_sub(1)
        }
        // The count was at `u32::MAX`, so nothing was given back and nothing is freed.
        Err(saturated) => saturated,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;
    use std::fs::{self, File, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::{env, io, mem, process, thread};

    use super::*;
    use crate::stop_message;
    use crate::tests::by_number;

    /// The path of a scratch file of this test process. The file exists and holds a few bytes.
    fn scratch(name: &str) -> PathBuf {
        let file = format!("retax-dstorage-unit-{}-{name}.bin", process::id());
        let path = env::temp_dir().join(file);
        fs::write(&path, b"retax").unwrap();
        path
    }

    /// A file object that holds `path` open for reading.
    fn object_of(path: &Path) -> *mut c_void {
        new_file_object(OwnedHandle::from(File::open(path).unwrap()))
    }

    /// Opens `path` for reading and shares it with nobody, which fails while another handle reads it.
    fn open_alone(path: &Path) -> io::Result<File> {
        OpenOptions::new().read(true).share_mode(0).open(path)
    }

    /// Calls `AddRef` or `Release` through the table of `object`, and gives the new count.
    ///
    /// # Safety
    ///
    /// `object` must be a live file object, and `position` 1 or 2. At position 2 the caller gives up a reference it
    /// holds.
    unsafe fn count_call(object: *mut c_void, position: usize) -> u32 {
        // SAFETY: the caller gives a live object, which begins with the pointer to its table.
        let table = unsafe { object.cast::<*const *const ()>().read() };
        // SAFETY: a table has `METHODS` entries, and `position` is below that.
        let method = unsafe { table.wrapping_add(position).read() };
        // SAFETY: positions 1 and 2 are `AddRef` and `Release`, which take the object and give the new count.
        let method = unsafe {
            mem::transmute::<*const (), unsafe extern "system" fn(*mut c_void) -> u32>(method)
        };
        // SAFETY: the caller gives a live object.
        unsafe { method(object) }
    }

    /// A file object, to be used from another thread.
    #[derive(Clone, Copy)]
    struct Shared(*mut c_void);

    // SAFETY: a file object may be used from any thread: its table is never written, its count is atomic, and its
    // handle is only closed, by the last `Release`.
    unsafe impl Send for Shared {}

    impl Shared {
        /// The object. A closure that calls this captures the whole wrapper, not the pointer in it.
        fn object(self) -> *mut c_void {
            self.0
        }
    }

    #[test]
    fn add_ref_and_release_give_the_new_count() {
        let path = scratch("count");
        let object = object_of(&path);
        // SAFETY: the test holds one reference.
        assert_eq!(unsafe { count_call(object, 1) }, 2);
        // SAFETY: the test holds two references and gives one up.
        assert_eq!(unsafe { count_call(object, 2) }, 1);
        // SAFETY: the test gives up its last reference.
        assert_eq!(unsafe { count_call(object, 2) }, 0);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_file_stays_open_until_the_last_release() {
        let path = scratch("held");
        let object = object_of(&path);
        // SAFETY: the test holds one reference.
        assert_eq!(unsafe { count_call(object, 1) }, 2);
        // SAFETY: the test holds two references and gives one up.
        assert_eq!(unsafe { count_call(object, 2) }, 1);
        // 32 is `ERROR_SHARING_VIOLATION`.
        assert_eq!(open_alone(&path).unwrap_err().raw_os_error(), Some(32));
        // SAFETY: the test gives up its last reference.
        assert_eq!(unsafe { count_call(object, 2) }, 0);
        assert!(open_alone(&path).is_ok());
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn references_taken_and_given_back_on_many_threads_leave_one() {
        let path = scratch("threads");
        let object = object_of(&path);
        let shared = Shared(object);
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(move || {
                    for _ in 0..1000 {
                        // SAFETY: the test holds a reference until after the threads end.
                        unsafe { count_call(shared.object(), 1) };
                        // SAFETY: this gives up the reference the line above took.
                        unsafe { count_call(shared.object(), 2) };
                    }
                });
            }
        });
        // SAFETY: the test gives up its last reference.
        assert_eq!(unsafe { count_call(object, 2) }, 0);
        assert!(open_alone(&path).is_ok());
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_release_at_the_largest_count_keeps_it_and_never_frees() {
        let path = scratch("saturated");
        let object = Box::into_raw(Box::new(FileObject {
            table: &FILE_TABLE,
            refs: AtomicU32::new(u32::MAX),
            handle: OwnedHandle::from(File::create(&path).unwrap()),
        }));
        // SAFETY: `object` is still allocated, and `AddRef` gives up no reference.
        assert_eq!(unsafe { count_call(object.cast(), 1) }, u32::MAX);
        // SAFETY: `object` is live, and at the largest count `Release` does not free it.
        assert_eq!(unsafe { count_call(object.cast(), 2) }, u32::MAX);
        // The object still holds the file open: 32 is `ERROR_SHARING_VIOLATION`.
        assert_eq!(open_alone(&path).unwrap_err().raw_os_error(), Some(32));
        // SAFETY: `object` is still allocated, and no other thread has it.
        let count = unsafe { &*object }.refs.load(Ordering::Relaxed);
        assert_eq!(count, u32::MAX);
        // SAFETY: `Box::into_raw` made this pointer above, and nothing uses it afterwards.
        drop(unsafe { Box::from_raw(object) });
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_file_table_answers_positions_1_and_2_and_stops_at_every_other() {
        let stops = by_number::<FileObject>();
        for (position, (&method, stop)) in FILE_TABLE.0.iter().zip(stops).enumerate() {
            let expected = match position {
                1 => add_ref as *const (),
                2 => release as *const (),
                _ => stop,
            };
            assert_eq!(method, expected, "position {position}");
        }
    }

    #[test]
    fn a_stop_names_the_file_interface() {
        assert_eq!(
            stop_message(FileObject::NAME, 3),
            "XCRDAPI.dll IDStorageFile method 3 is not answered"
        );
    }
}
