use alloc::{sync::Arc, vec::Vec};
use core::ops::Range;
use kernel_core::{vfs::OpenNode, vm::VmError, PAGE_SIZE};
use spin::Mutex;

use super::UserFrame;

const MAX_OBJECT_SIZE: u64 = 64 * 1024 * 1024;

#[derive(Clone, PartialEq)]
pub(super) struct Backing {
    pub origin: u64,
    pub source: Source,
}

#[derive(Clone)]
pub(super) enum Source {
    File {
        node: OpenNode,
        length: u64,
        offset: u64,
    },
    Shared(Arc<SharedMemory>),
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::File {
                    node,
                    length,
                    offset,
                },
                Self::File {
                    node: other_node,
                    length: other_len,
                    offset: other_offset,
                },
            ) => node == other_node && length == other_len && offset == other_offset,
            (Self::Shared(left), Self::Shared(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

pub struct SharedMemory {
    length: u64,
    pub(super) frames: Mutex<Vec<(u64, Arc<UserFrame>)>>,
}

impl SharedMemory {
    pub fn new(length: u64) -> Result<Arc<Self>, VmError> {
        if !(1..=MAX_OBJECT_SIZE).contains(&length) {
            return Err(VmError::Invalid);
        }
        Arc::try_new(Self {
            length: length.div_ceil(PAGE_SIZE) * PAGE_SIZE,
            frames: Mutex::new(Vec::new()),
        })
        .map_err(|_| VmError::NoSpace)
    }

    pub fn length(&self) -> u64 {
        self.length
    }
}

pub struct FilePage {
    pub node: OpenNode,
    pub range: Range<usize>,
}
