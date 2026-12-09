//! The kinds of object retax makes. Each has its own method table, so a table's address tells the kind.

use std::ptr;

use crate::device::DEVICE_TABLE;
use crate::object::Table;

/// A kind of object retax makes.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Device,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Device => "device",
        }
    }
}

/// The method table of `kind`.
pub(crate) fn table_of(kind: Kind) -> *const Table {
    match kind {
        Kind::Device => &raw const DEVICE_TABLE,
    }
}

/// The kind whose method table is `table`, if retax made that table.
pub(crate) fn of_table(table: *const Table) -> Option<Kind> {
    [Kind::Device]
        .into_iter()
        .find(|&kind| ptr::eq(table_of(kind), table))
}

/// What a stop says when the program calls a method retax does not implement.
pub(crate) fn stop_message(kind: Kind, position: usize) -> String {
    format!("{} method {position} is not implemented", kind.name())
}

#[cfg(test)]
mod tests {
    use super::{Kind, stop_message};

    #[test]
    fn a_stop_names_the_object_and_the_position() {
        assert_eq!(
            stop_message(Kind::Device, 17),
            "device method 17 is not implemented"
        );
    }
}
