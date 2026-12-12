use super::{le32, set32, Ext2, Node, VfsError, MAX_BLOCK, SECTOR_SIZE};

const DIRECT: u64 = 12;
const POINTER_BYTES: u64 = 4;

struct BlockPath {
    slot: usize,
    indexes: [u32; 3],
    depth: usize,
}

impl Ext2 {
    fn fanout(&self) -> u64 {
        u64::from(self.layout.block_size) / POINTER_BYTES
    }

    fn path(&self, mut block: u64) -> Result<BlockPath, VfsError> {
        if block < DIRECT {
            return Ok(BlockPath {
                slot: block as usize,
                indexes: [0; 3],
                depth: 0,
            });
        }
        let fanout = self.fanout();
        block -= DIRECT;
        for depth in 1..=3 {
            let count = fanout.pow(depth as u32);
            if block < count {
                let mut indexes = [0; 3];
                for index in indexes[..depth].iter_mut().rev() {
                    *index = (block % fanout) as u32;
                    block /= fanout;
                }
                return Ok(BlockPath {
                    slot: DIRECT as usize + depth - 1,
                    indexes,
                    depth,
                });
            }
            block -= count;
        }
        Err(VfsError::OffsetOverflow)
    }

    pub(super) fn check_size(&self, len: u64) -> Result<(), VfsError> {
        if len > i32::MAX as u64 && !self.layout.large_file {
            return Err(VfsError::OffsetOverflow);
        }
        if len != 0 {
            self.path((len - 1) / u64::from(self.layout.block_size))?;
        }
        Ok(())
    }

    fn read_word(&self, address: u64) -> Result<u32, VfsError> {
        let mut bytes = [0; 4];
        self.read_at(address, &mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn pointer_address(&self, block: u32, index: u32) -> u64 {
        self.layout.block_offset(block) + u64::from(index) * POINTER_BYTES
    }

    pub(super) fn resolve_block(&self, node: &Node, logical: u64) -> Result<Option<u32>, VfsError> {
        if self.layout.extents {
            return self.extent_block(node, logical);
        }
        let path = self.path(logical)?;
        let mut block = node.pointer(path.slot);
        let mut ancestors = [0; 3];
        for depth in 0..=path.depth {
            if block == 0 {
                return Ok(None);
            }
            self.check_data_block(block)?;
            if ancestors[..depth].contains(&block) {
                return Err(VfsError::CorruptFilesystem);
            }
            if depth == path.depth {
                return Ok(Some(block));
            }
            ancestors[depth] = block;
            block = self.read_word(self.pointer_address(block, path.indexes[depth]))?;
        }
        unreachable!("block path includes its data block")
    }

    pub(super) fn ensure_block(&mut self, node: &mut Node, logical: u64) -> Result<u32, VfsError> {
        if self.layout.extents {
            return self.ensure_extent(node, logical);
        }
        let path = self.path(logical)?;
        let mut block = node.pointer(path.slot);
        if block == 0 {
            block = self.allocate_for(node)?;
            node.set_pointer(path.slot, block);
        }
        let mut ancestors = [0; 3];
        for (depth, index) in path.indexes[..path.depth].iter().enumerate() {
            self.check_data_block(block)?;
            if ancestors[..depth].contains(&block) {
                return Err(VfsError::CorruptFilesystem);
            }
            ancestors[depth] = block;
            let address = self.pointer_address(block, *index);
            block = self.read_word(address)?;
            if block == 0 {
                block = self.allocate_for(node)?;
                self.stage_at(address, &block.to_le_bytes())?;
            }
        }
        if ancestors[..path.depth].contains(&block) {
            return Err(VfsError::CorruptFilesystem);
        }
        self.check_data_block(block)?;
        Ok(block)
    }

    pub(super) fn allocate_for(&mut self, node: &mut Node) -> Result<u32, VfsError> {
        let preferred = (node.number - 1) / self.layout.inodes_per_group;
        let sectors = self.layout.block_size / SECTOR_SIZE as u32;
        let count = le32(&node.raw, 28)
            .checked_add(sectors)
            .ok_or(VfsError::NoSpace)?;
        let block = self.allocate_block(preferred)?;
        set32(&mut node.raw, 28, count);
        Ok(block)
    }

    pub(super) fn release_for(&mut self, node: &mut Node, block: u32) -> Result<(), VfsError> {
        let sectors = self.layout.block_size / SECTOR_SIZE as u32;
        let count = le32(&node.raw, 28)
            .checked_sub(sectors)
            .ok_or(VfsError::CorruptFilesystem)?;
        self.free_block(block)?;
        set32(&mut node.raw, 28, count);
        Ok(())
    }

    pub(super) fn free_after(&mut self, node: &mut Node, blocks: u64) -> Result<(), VfsError> {
        if self.layout.extents {
            return self.trim_extents(node, blocks);
        }
        let mut base = 0u64;
        let fanout = self.fanout();
        for index in 0usize..15 {
            let depth = index.saturating_sub(11usize);
            let block = node.pointer(index);
            let capacity = fanout.pow(depth as u32);
            let keep = blocks.saturating_sub(base);
            if block != 0 && keep < capacity {
                let mut ancestors = [0; 3];
                if self.prune(node, block, depth, keep, &mut ancestors[..depth])? {
                    node.set_pointer(index, 0);
                }
            }
            base += capacity;
        }
        Ok(())
    }

    // Returns true if the incoming pointer should be cleared.
    fn prune(
        &mut self,
        node: &mut Node,
        block: u32,
        depth: usize,
        keep: u64,
        ancestors: &mut [u32],
    ) -> Result<bool, VfsError> {
        if ancestors.contains(&block) {
            return Err(VfsError::CorruptFilesystem);
        }
        self.check_data_block(block)?;
        if depth == 0 {
            self.release_for(node, block)?;
            return Ok(true);
        }
        let slot = ancestors.len() - depth;
        ancestors[slot] = block;
        let span = self.fanout().pow((depth - 1) as u32);
        let mut live = false;
        for index in 0..self.fanout() as u32 {
            let address = self.pointer_address(block, index);
            let child = self.read_word(address)?;
            if child == 0 {
                continue;
            }
            let child_keep = keep.saturating_sub(u64::from(index) * span);
            if child_keep < span && self.prune(node, child, depth - 1, child_keep, ancestors)? {
                self.stage_at(address, &0u32.to_le_bytes())?;
            } else {
                live = true;
            }
        }
        ancestors[slot] = 0;
        if !live {
            self.release_for(node, block)?;
        }
        Ok(!live)
    }

    pub(super) fn zero_tail(&mut self, node: &Node, start: u64, end: u64) -> Result<(), VfsError> {
        let block_size = u64::from(self.layout.block_size);
        let within = start % block_size;
        if start >= end || within == 0 {
            return Ok(());
        }
        if let Some(block) = self.resolve_block(node, start / block_size)? {
            let count = (end - start).min(block_size - within) as usize;
            self.stage_at(
                self.layout.block_offset(block) + within,
                &[0; MAX_BLOCK][..count],
            )?;
        }
        Ok(())
    }
}
