//! Depth-zero ext4 trees. Only initialized runs can be read or modified.
use super::{le16, le32, set16, set32, Ext2, Node, VfsError, EXTENT_FLAG};
use alloc::vec::Vec;

const MAGIC: u16 = 0xf30a;
const CAPACITY: usize = 4;
#[derive(Clone, Copy)]
pub(super) struct Run {
    pub(super) logical: u32,
    pub(super) physical: u32,
    pub(super) len: u32,
}

impl Node {
    pub(super) fn init_extents(&mut self) {
        set32(&mut self.raw, 32, EXTENT_FLAG);
        set16(&mut self.raw, 40, MAGIC);
        set16(&mut self.raw, 44, CAPACITY as u16);
    }

    fn set_runs(&mut self, runs: &[Run]) -> Result<(), VfsError> {
        if runs.len() > CAPACITY {
            return Err(VfsError::NoSpace);
        }
        set16(&mut self.raw, 42, runs.len() as u16);
        self.raw[52..100].fill(0);
        for (entry, run) in self.raw[52..100].chunks_exact_mut(12).zip(runs) {
            set32(entry, 0, run.logical);
            set16(entry, 4, run.len as u16);
            set32(entry, 8, run.physical);
        }
        Ok(())
    }
}

impl Ext2 {
    pub(super) fn extents(&self, node: &Node) -> Result<Vec<Run>, VfsError> {
        let raw = &node.raw;
        if le16(raw, 46) != 0 {
            return Err(VfsError::Unsupported);
        }
        let count = usize::from(le16(raw, 42));
        if le16(raw, 40) != MAGIC || le16(raw, 44) != CAPACITY as u16 || count > CAPACITY {
            return Err(VfsError::CorruptFilesystem);
        }
        let mut runs: Vec<Run> = Vec::new();
        runs.try_reserve_exact(CAPACITY + 1)
            .map_err(|_| VfsError::NoSpace)?;
        let mut next = 0;
        let mut total = 0;
        for entry in raw[52..100].chunks_exact(12).take(count) {
            let logical = le32(entry, 0);
            let len = u32::from(le16(entry, 4));
            let physical = le32(entry, 8);
            if len > 32768 || le16(entry, 6) != 0 {
                return Err(VfsError::Unsupported);
            }
            if len == 0
                || logical < next
                || physical == 0
                || physical > self.layout.blocks.saturating_sub(len)
                || runs
                    .iter()
                    .any(|r| physical < r.physical + r.len && r.physical < physical + len)
            {
                return Err(VfsError::CorruptFilesystem);
            }
            next = logical
                .checked_add(len)
                .ok_or(VfsError::CorruptFilesystem)?;
            total += len;
            runs.push(Run {
                logical,
                physical,
                len,
            });
        }
        if total * (self.layout.block_size / 512) != le32(raw, 28) {
            return Err(VfsError::CorruptFilesystem);
        }
        Ok(runs)
    }

    pub(super) fn extent_block(&self, node: &Node, logical: u64) -> Result<Option<u32>, VfsError> {
        let logical = u32::try_from(logical).map_err(|_| VfsError::OffsetOverflow)?;
        for r in self.extents(node)? {
            if (r.logical..r.logical + r.len).contains(&logical) {
                let block = r.physical + (logical - r.logical);
                self.check_data_block(block)?;
                return Ok(Some(block));
            }
        }
        Ok(None)
    }

    pub(super) fn ensure_extent(&mut self, node: &mut Node, logical: u64) -> Result<u32, VfsError> {
        if let Some(block) = self.extent_block(node, logical)? {
            return Ok(block);
        }
        let logical = u32::try_from(logical).map_err(|_| VfsError::OffsetOverflow)?;
        if logical == u32::MAX {
            return Err(VfsError::OffsetOverflow);
        }
        let mut runs = self.extents(node)?;
        let physical = self.allocate_for(node)?;
        let at = runs.partition_point(|r| r.logical < logical);
        runs.insert(
            at,
            Run {
                logical,
                physical,
                len: 1,
            },
        );
        let mut i = 1;
        while i < runs.len() {
            let a = runs[i - 1];
            let b = runs[i];
            if a.logical + a.len == b.logical
                && a.physical + a.len == b.physical
                && a.len + b.len <= 32768
            {
                runs[i - 1].len += b.len;
                runs.remove(i);
            } else {
                i += 1;
            }
        }
        node.set_runs(&runs)?;
        Ok(physical)
    }

    pub(super) fn trim_extents(&mut self, node: &mut Node, blocks: u64) -> Result<(), VfsError> {
        let mut runs = self.extents(node)?;
        for run in &mut runs {
            let keep = blocks
                .saturating_sub(u64::from(run.logical))
                .min(u64::from(run.len)) as u32;
            for index in keep..run.len {
                self.release_for(node, run.physical + index)?;
            }
            run.len = keep;
        }
        runs.retain(|r| r.len != 0);
        node.set_runs(&runs)
    }
}
