use super::{le16, le32, Ext2, VfsError, MAX_BLOCK, SECTOR_SIZE, SUPER_MAGIC};

const COMPAT_EXT_ATTR: u32 = 0x08;
const COMPAT_RESIZE_INODE: u32 = 0x10;
const COMPAT_DIR_INDEX: u32 = 0x20;
pub(super) const HAS_JOURNAL: u32 = 4;
pub(super) const RECOVER: u32 = 4;
const EXTENTS: u32 = 0x40;
const INCOMPAT_FILETYPE: u32 = 0x02;
const RO_SPARSE_SUPER: u32 = 0x01;
const RO_LARGE_FILE: u32 = 0x02;
const DESCRIPTOR_BYTES: u64 = 32;
const MAX_GROUPS: u32 = 16_384;

pub(super) struct Layout {
    pub block_size: u32,
    pub blocks: u32,
    pub inodes: u32,
    pub first_block: u32,
    pub blocks_per_group: u32,
    pub inodes_per_group: u32,
    pub inode_size: u16,
    pub first_inode: u32,
    pub groups: u32,
    pub extents: bool,
    pub filetype: bool,
    pub large_file: bool,
    reserved_gdt: u32,
    sparse_super: bool,
}

impl Layout {
    pub fn parse(superblock: &[u8; SECTOR_SIZE], available: u64) -> Result<Self, VfsError> {
        if le16(superblock, 56) != SUPER_MAGIC {
            return Err(VfsError::CorruptFilesystem);
        }
        let revision = le32(superblock, 76);
        let shift = le32(superblock, 24);
        if revision > 1 || shift > 2 || le32(superblock, 72) != 0 || le32(superblock, 28) != shift {
            return Err(VfsError::Unsupported);
        }
        let block_size = 1024 << shift;
        let blocks = le32(superblock, 4);
        let inodes = le32(superblock, 0);
        let first_block = le32(superblock, 20);
        let blocks_per_group = le32(superblock, 32);
        let inodes_per_group = le32(superblock, 40);
        let (first_inode, inode_size, compat, incompat, read_only) = if revision == 0 {
            (11, 128, 0, 0, 0)
        } else {
            (
                le32(superblock, 84),
                le16(superblock, 88),
                le32(superblock, 92),
                le32(superblock, 96),
                le32(superblock, 100),
            )
        };
        if compat & !(HAS_JOURNAL | COMPAT_EXT_ATTR | COMPAT_RESIZE_INODE | COMPAT_DIR_INDEX) != 0
            || incompat & !(INCOMPAT_FILETYPE | EXTENTS | RECOVER) != 0
            || read_only & !(RO_SPARSE_SUPER | RO_LARGE_FILE) != 0
        {
            return Err(VfsError::Unsupported);
        }
        if (compat & HAS_JOURNAL != 0
            && (incompat & EXTENTS == 0
                || le32(superblock, 224) != 8
                || le32(superblock, 228) != 0))
            || (incompat & RECOVER != 0 && compat & HAS_JOURNAL == 0)
            || (incompat & EXTENTS != 0
                && (le32(superblock, 232) != 0 || le32(superblock, 336) != 0))
        {
            return Err(VfsError::Unsupported);
        }
        if first_block != u32::from(block_size == 1024)
            || blocks <= first_block
            || u64::from(blocks) * u64::from(block_size) / SECTOR_SIZE as u64 > available
            || !(1..=block_size * 8).contains(&blocks_per_group)
            || blocks_per_group != le32(superblock, 36)
            || !(1..=block_size * 8).contains(&inodes_per_group)
            || !inode_size.is_power_of_two()
            || !(128..=block_size as u16).contains(&inode_size)
            || inodes_per_group % (block_size / u32::from(inode_size)) != 0
            || !(11..=inodes).contains(&first_inode)
            || le32(superblock, 12) > blocks - first_block
            || le32(superblock, 16) > inodes
        {
            return Err(VfsError::CorruptFilesystem);
        }
        let groups = (blocks - first_block).div_ceil(blocks_per_group);
        if groups != inodes.div_ceil(inodes_per_group) || groups > MAX_GROUPS {
            return Err(VfsError::CorruptFilesystem);
        }
        Ok(Self {
            block_size,
            blocks,
            inodes,
            first_block,
            blocks_per_group,
            inodes_per_group,
            inode_size,
            first_inode,
            groups,
            extents: incompat & EXTENTS != 0,
            filetype: incompat & INCOMPAT_FILETYPE != 0,
            large_file: read_only & RO_LARGE_FILE != 0,
            reserved_gdt: if compat & COMPAT_RESIZE_INODE != 0 {
                u32::from(le16(superblock, 206))
            } else {
                0
            },
            sparse_super: read_only & RO_SPARSE_SUPER != 0,
        })
    }

    pub fn block_offset(&self, block: u32) -> u64 {
        u64::from(self.block_size) * u64::from(block)
    }

    pub fn sectors(&self) -> u64 {
        self.block_offset(self.blocks) / SECTOR_SIZE as u64
    }

    pub fn block_group(&self, block: u32) -> Result<u32, VfsError> {
        if !(self.first_block..self.blocks).contains(&block) {
            return Err(VfsError::CorruptFilesystem);
        }
        Ok((block - self.first_block) / self.blocks_per_group)
    }

    fn header_blocks(&self, group: u32) -> u32 {
        if self.sparse_super
            && group > 1
            && ![3, 5, 7].into_iter().any(|base| is_power(group, base))
        {
            return 0;
        }
        let table_blocks = (self.groups * DESCRIPTOR_BYTES as u32).div_ceil(self.block_size);
        1 + table_blocks + self.reserved_gdt
    }
}

fn is_power(mut number: u32, base: u32) -> bool {
    while number % base == 0 {
        number /= base;
    }
    number == 1
}

pub(super) struct Group {
    pub descriptor: u64,
    pub first: u32,
    pub end: u32,
    pub header_end: u32,
    pub block_bitmap: u32,
    pub inode_bitmap: u32,
    pub inode_table: u32,
    pub inode_table_end: u32,
    pub free_blocks: u16,
    pub free_inodes: u16,
    pub used_dirs: u16,
    pub first_inode: u32,
    pub inodes: u32,
}

impl Group {
    pub fn has_data_block(&self, block: u32) -> bool {
        (self.header_end..self.end).contains(&block)
            && block != self.block_bitmap
            && block != self.inode_bitmap
            && !(self.inode_table..self.inode_table_end).contains(&block)
    }
}

impl Ext2 {
    pub(super) fn group(&self, index: u32) -> Result<Group, VfsError> {
        let layout = &self.layout;
        if index >= layout.groups {
            return Err(VfsError::CorruptFilesystem);
        }
        let descriptor =
            layout.block_offset(layout.first_block + 1) + u64::from(index) * DESCRIPTOR_BYTES;
        let mut bytes = [0; DESCRIPTOR_BYTES as usize];
        self.read_at(descriptor, &mut bytes)?;
        let first = layout.first_block + index * layout.blocks_per_group;
        let end = first
            .saturating_add(layout.blocks_per_group)
            .min(layout.blocks);
        let header_end = first
            .checked_add(layout.header_blocks(index))
            .ok_or(VfsError::CorruptFilesystem)?;
        let block_bitmap = le32(&bytes, 0);
        let inode_bitmap = le32(&bytes, 4);
        let inode_table = le32(&bytes, 8);
        let table_blocks =
            (layout.inodes_per_group * u32::from(layout.inode_size)).div_ceil(layout.block_size);
        let inode_table_end = inode_table
            .checked_add(table_blocks)
            .ok_or(VfsError::CorruptFilesystem)?;
        let first_inode = index * layout.inodes_per_group + 1;
        let inodes = (layout.inodes - first_inode + 1).min(layout.inodes_per_group);
        let free_blocks = le16(&bytes, 12);
        let free_inodes = le16(&bytes, 14);
        let used_dirs = le16(&bytes, 16);
        let table = inode_table..inode_table_end;
        if !(header_end..end).contains(&block_bitmap)
            || !(header_end..end).contains(&inode_bitmap)
            || inode_bitmap == block_bitmap
            || inode_table < header_end
            || inode_table_end > end
            || table.contains(&block_bitmap)
            || table.contains(&inode_bitmap)
            || u32::from(free_blocks) > end - first
            || u32::from(free_inodes) + u32::from(used_dirs) > inodes
        {
            return Err(VfsError::CorruptFilesystem);
        }
        Ok(Group {
            descriptor,
            first,
            end,
            header_end,
            block_bitmap,
            inode_bitmap,
            inode_table,
            inode_table_end,
            free_blocks,
            free_inodes,
            used_dirs,
            first_inode,
            inodes,
        })
    }

    pub(super) fn bitmap_bit(&self, bitmap: u32, index: u32) -> Result<bool, VfsError> {
        let mut byte = [0];
        self.read_at(
            self.layout.block_offset(bitmap) + u64::from(index / 8),
            &mut byte,
        )?;
        Ok(byte[0] & (1 << (index % 8)) != 0)
    }

    fn bitmap_change(&mut self, bitmap: u32, index: u32, allocate: bool) -> Result<(), VfsError> {
        let address = self.layout.block_offset(bitmap) + u64::from(index / 8);
        let mut byte = [0];
        self.read_at(address, &mut byte)?;
        let bit = 1 << (index % 8);
        if (byte[0] & bit != 0) == allocate {
            return Err(VfsError::CorruptFilesystem);
        }
        byte[0] ^= bit;
        self.stage_at(address, &byte)
    }

    fn adjust_super(&mut self, offset: u64, change: i32, maximum: u32) -> Result<(), VfsError> {
        let address = 1024 + offset;
        let mut raw = [0; 4];
        self.read_at(address, &mut raw)?;
        let value = u32::from_le_bytes(raw)
            .checked_add_signed(change)
            .filter(|&value| value <= maximum)
            .ok_or(VfsError::CorruptFilesystem)?;
        self.stage_at(address, &value.to_le_bytes())
    }

    fn change_block(&mut self, group: &Group, block: u32, allocate: bool) -> Result<(), VfsError> {
        if self.in_journal(block) || !group.has_data_block(block) {
            return Err(VfsError::CorruptFilesystem);
        }
        self.bitmap_change(group.block_bitmap, block - group.first, allocate)?;
        let change = if allocate { -1 } else { 1 };
        let free = group
            .free_blocks
            .checked_add_signed(change as i16)
            .filter(|&value| u32::from(value) <= group.end - group.first)
            .ok_or(VfsError::CorruptFilesystem)?;
        self.stage_at(group.descriptor + 12, &free.to_le_bytes())?;
        self.adjust_super(12, change, self.layout.blocks - self.layout.first_block)
    }

    pub(super) fn allocate_block(&mut self, preferred: u32) -> Result<u32, VfsError> {
        let mut bitmap = [0; MAX_BLOCK];
        let length = self.layout.block_size as usize;
        for index in (preferred..self.layout.groups).chain(0..preferred) {
            let group = self.group(index)?;
            if group.free_blocks == 0 {
                continue;
            }
            self.read_at(
                self.layout.block_offset(group.block_bitmap),
                &mut bitmap[..length],
            )?;
            let block = (group.header_end..group.end)
                .find(|&block| {
                    group.has_data_block(block) && bit_is_clear(&bitmap, block - group.first)
                })
                .ok_or(VfsError::CorruptFilesystem)?;
            self.change_block(&group, block, true)?;
            self.stage_at(self.layout.block_offset(block), &[0; MAX_BLOCK][..length])?;
            return Ok(block);
        }
        Err(VfsError::NoSpace)
    }

    pub(super) fn free_block(&mut self, block: u32) -> Result<(), VfsError> {
        let group = self.group(self.layout.block_group(block)?)?;
        self.change_block(&group, block, false)
    }

    pub(super) fn check_data_block(&self, block: u32) -> Result<(), VfsError> {
        let group = self.group(self.layout.block_group(block)?)?;
        if !self.in_journal(block)
            && group.has_data_block(block)
            && self.bitmap_bit(group.block_bitmap, block - group.first)?
        {
            Ok(())
        } else {
            Err(VfsError::CorruptFilesystem)
        }
    }

    fn change_inode(
        &mut self,
        group: &Group,
        number: u32,
        is_dir: bool,
        allocate: bool,
    ) -> Result<(), VfsError> {
        let index = number
            .checked_sub(group.first_inode)
            .filter(|&index| index < group.inodes && number >= self.layout.first_inode)
            .ok_or(VfsError::CorruptFilesystem)?;
        self.bitmap_change(group.inode_bitmap, index, allocate)?;
        let change = if allocate { -1 } else { 1 };
        let free = group
            .free_inodes
            .checked_add_signed(change as i16)
            .ok_or(VfsError::CorruptFilesystem)?;
        let dirs = if is_dir {
            group
                .used_dirs
                .checked_add_signed(-change as i16)
                .ok_or(VfsError::CorruptFilesystem)?
        } else {
            group.used_dirs
        };
        if u32::from(free) + u32::from(dirs) > group.inodes {
            return Err(VfsError::CorruptFilesystem);
        }
        self.stage_at(group.descriptor + 14, &free.to_le_bytes())?;
        self.stage_at(group.descriptor + 16, &dirs.to_le_bytes())?;
        self.adjust_super(16, change, self.layout.inodes)
    }

    pub(super) fn allocate_inode(&mut self, preferred: u32, is_dir: bool) -> Result<u32, VfsError> {
        let mut bitmap = [0; MAX_BLOCK];
        let length = self.layout.block_size as usize;
        for index in (preferred..self.layout.groups).chain(0..preferred) {
            let group = self.group(index)?;
            if group.free_inodes == 0 {
                continue;
            }
            self.read_at(
                self.layout.block_offset(group.inode_bitmap),
                &mut bitmap[..length],
            )?;
            let local = self.layout.first_inode.saturating_sub(group.first_inode)..group.inodes;
            let number = local
                .filter(|&bit| bit_is_clear(&bitmap, bit))
                .map(|bit| group.first_inode + bit)
                .next()
                .ok_or(VfsError::CorruptFilesystem)?;
            self.change_inode(&group, number, is_dir, true)?;
            let address = self.inode_address(number, false)?;
            self.stage_at(address, &[0; MAX_BLOCK][..self.layout.inode_size as usize])?;
            return Ok(number);
        }
        Err(VfsError::NoSpace)
    }

    pub(super) fn free_inode(&mut self, number: u32, is_dir: bool) -> Result<(), VfsError> {
        let group = self.group((number - 1) / self.layout.inodes_per_group)?;
        self.change_inode(&group, number, is_dir, false)
    }
}

fn bit_is_clear(bitmap: &[u8], index: u32) -> bool {
    bitmap[(index / 8) as usize] & (1 << (index % 8)) == 0
}
