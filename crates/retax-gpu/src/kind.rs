//! The kinds of object retax makes. Each has its own method table, so a table's address tells the kind.

use std::ptr;

use crate::device::DEVICE_TABLE;
use crate::list::COMMAND_LIST_TABLE;
use crate::object::Table;
use crate::pipeline::{PIPELINE_STATE_TABLE, ROOT_SIGNATURE_TABLE};
use crate::queue::COMMAND_QUEUE_TABLE;
use crate::resource::{
    COMMAND_ALLOCATOR_TABLE, DESCRIPTOR_HEAP_TABLE, FENCE_TABLE, RESOURCE_TABLE,
};

/// A kind of object retax makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Device,
    CommandQueue,
    CommandAllocator,
    CommandList,
    DescriptorHeap,
    Resource,
    Fence,
    RootSignature,
    PipelineState,
}

impl Kind {
    const ALL: [Kind; 9] = [
        Kind::Device,
        Kind::CommandQueue,
        Kind::CommandAllocator,
        Kind::CommandList,
        Kind::DescriptorHeap,
        Kind::Resource,
        Kind::Fence,
        Kind::RootSignature,
        Kind::PipelineState,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Device => "device",
            Kind::CommandQueue => "command queue",
            Kind::CommandAllocator => "command allocator",
            Kind::CommandList => "command list",
            Kind::DescriptorHeap => "descriptor heap",
            Kind::Resource => "resource",
            Kind::Fence => "fence",
            Kind::RootSignature => "root signature",
            Kind::PipelineState => "pipeline state",
        }
    }
}

/// The method table of `kind`.
pub(crate) fn table_of(kind: Kind) -> *const Table {
    match kind {
        Kind::Device => &raw const DEVICE_TABLE,
        Kind::CommandQueue => &raw const COMMAND_QUEUE_TABLE,
        Kind::CommandAllocator => &raw const COMMAND_ALLOCATOR_TABLE,
        Kind::CommandList => &raw const COMMAND_LIST_TABLE,
        Kind::DescriptorHeap => &raw const DESCRIPTOR_HEAP_TABLE,
        Kind::Resource => &raw const RESOURCE_TABLE,
        Kind::Fence => &raw const FENCE_TABLE,
        Kind::RootSignature => &raw const ROOT_SIGNATURE_TABLE,
        Kind::PipelineState => &raw const PIPELINE_STATE_TABLE,
    }
}

/// The kind whose method table is `table`, if retax made that table.
pub(crate) fn of_table(table: *const Table) -> Option<Kind> {
    Kind::ALL
        .into_iter()
        .find(|&kind| ptr::eq(table_of(kind), table))
}

/// What a stop says when the program calls a method retax does not implement.
pub(crate) fn stop_message(kind: Kind, position: usize) -> String {
    format!("{} method {position} is not implemented", kind.name())
}

#[cfg(test)]
mod tests {
    use super::{Kind, of_table, stop_message, table_of};

    #[test]
    fn each_kind_has_a_table_of_its_own() {
        for kind in Kind::ALL {
            assert_eq!(of_table(table_of(kind)), Some(kind));
        }
    }

    #[test]
    fn a_stop_names_the_object_and_the_position() {
        assert_eq!(
            stop_message(Kind::Device, 17),
            "device method 17 is not implemented"
        );
    }
}
