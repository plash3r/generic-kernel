//! Internal JBD2 v2, 32-bit block tags without optional journal features.
//! One synchronous transaction at a time, with full data and metadata logging.
use super::{
    block_error, layout::RECOVER, le32, set32, Ext2, VfsError, MAX_BLOCK, SECTOR_SIZE, SUPER_SECTOR,
};
use alloc::vec::Vec;

const MAGIC: u32 = 0xc03b3998;
const DESCRIPTOR: u32 = 1;
const COMMIT: u32 = 2;
const SUPER: u32 = 4;
const ESCAPE: u32 = 1;
const SAME_UUID: u32 = 2;
const LAST: u32 = 8;
const BAD: VfsError = VfsError::CorruptFilesystem;

#[derive(Clone, Copy)]
pub(super) struct Journal {
    base: u32,
    blocks: u32,
    sequence: u32,
    uuid: [u8; 16],
}

fn get(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn put(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

impl Journal {
    fn contains(self, block: u32) -> bool {
        (self.base..self.base + self.blocks).contains(&block)
    }
    fn advance(self, pos: u32) -> u32 {
        if pos + 1 == self.blocks {
            1
        } else {
            pos + 1
        }
    }
}

impl Ext2 {
    pub(super) fn in_journal(&self, block: u32) -> bool {
        self.journal.is_some_and(|j| j.contains(block))
    }

    fn write_disk(&self, block: u32, bytes: &[u8]) -> Result<(), VfsError> {
        if block >= self.layout.blocks || bytes.len() != self.layout.block_size as usize {
            return Err(BAD);
        }
        let start = self.layout.block_offset(block) / SECTOR_SIZE as u64;
        for (i, sector) in bytes.chunks_exact(SECTOR_SIZE).enumerate() {
            self.device
                .write_sector(start + i as u64, sector.try_into().unwrap())
                .map_err(block_error)?;
        }
        Ok(())
    }

    pub(super) fn open_journal(&mut self, sb: &[u8; SECTOR_SIZE]) -> Result<(), VfsError> {
        let (base, blocks) = self.journal_range()?;

        let mut header = [0; SECTOR_SIZE];
        self.read_at(self.layout.block_offset(base), &mut header)?;
        if get(&header, 0) != MAGIC
            || get(&header, 4) != SUPER
            || get(&header, 12) != self.layout.block_size
            || get(&header, 16) != blocks
            || get(&header, 20) != 1
            || header[32..48] != [0; 16]
            || header[48..64] != sb[104..120]
            || get(&header, 64) != 1
        {
            return Err(VfsError::Unsupported);
        }
        let mut journal = Journal {
            base,
            blocks,
            sequence: get(&header, 24),
            uuid: header[48..64].try_into().unwrap(),
        };
        self.journal = Some(journal);
        let start = get(&header, 28);
        if le32(sb, 96) & RECOVER == 0 {
            return if start == 0 { Ok(()) } else { Err(BAD) };
        }
        if !self.writable || start >= journal.blocks {
            return Err(BAD);
        }
        if start != 0 {
            self.replay(&mut journal, start, sb)?;
        }
        if self.journal_range()? != (base, blocks) {
            return Err(BAD);
        }
        self.validate()?;
        self.checkpoint(journal)?;
        self.staged = Vec::new();
        Ok(())
    }

    fn journal_range(&self) -> Result<(u32, u32), VfsError> {
        let inode = self.read_inode(8)?;
        inode.check_file()?;
        let runs = self.extents(&inode)?;
        let [run] = runs.as_slice() else {
            return Err(VfsError::Unsupported);
        };
        if run.logical != 0 || run.len < 1024 || inode.len()? != self.layout.block_offset(run.len) {
            return Err(BAD);
        }
        let base = run.physical;
        let end = base + run.len;
        let mut block = base;
        while block < end {
            let group = self.group(self.layout.block_group(block)?)?;
            let mut bitmap = [0; MAX_BLOCK];
            self.read_at(
                self.layout.block_offset(group.block_bitmap),
                &mut bitmap[..self.layout.block_size as usize],
            )?;
            while block < end && block < group.end {
                let bit = block - group.first;
                if !group.has_data_block(block)
                    || bitmap[(bit / 8) as usize] & (1 << (bit % 8)) == 0
                {
                    return Err(BAD);
                }
                block += 1;
            }
        }
        Ok((base, run.len))
    }

    // Keep references into the immutable log until we know the commit boundary.
    // No home sector is written until the entire supported chain validates.
    fn replay(
        &mut self,
        j: &mut Journal,
        start: u32,
        sb: &[u8; SECTOR_SIZE],
    ) -> Result<(), VfsError> {
        let size = self.layout.block_size as usize;
        let mut desc = [0; MAX_BLOCK];
        let mut records = Vec::new();
        let limit = super::MAX_STAGED_SECTORS / (size / SECTOR_SIZE);
        records
            .try_reserve_exact(limit)
            .map_err(|_| VfsError::NoSpace)?;
        let mut committed = 0;
        let mut pos = start;
        let mut sequence = j.sequence;
        // Bound the walk to one revolution even for a malformed ring.
        let mut remaining = j.blocks - 1;
        loop {
            if remaining == 0 {
                return Err(BAD);
            }
            self.read_at(self.layout.block_offset(j.base + pos), &mut desc[..size])?;
            if get(&desc, 0) != MAGIC || get(&desc, 8) != sequence {
                break;
            }
            remaining -= 1;
            pos = j.advance(pos);
            // checkpoint advances past the last observed transaction, including
            // an incomplete tail whose sequence must not be reused.
            j.sequence = sequence;
            match get(&desc, 4) {
                COMMIT => {
                    committed = records.len();
                    sequence = sequence.wrapping_add(1);
                    continue;
                }
                DESCRIPTOR => {}
                _ => return Err(VfsError::Unsupported),
            }
            let mut at = 12;
            loop {
                if at + 8 > size || remaining == 0 {
                    return Err(BAD);
                }
                if records.len() == limit {
                    return Err(VfsError::NoSpace);
                }
                let target = get(&desc, at);
                let flags = get(&desc, at + 4);
                if flags & !(ESCAPE | SAME_UUID | LAST) != 0
                    || target < self.layout.first_block
                    || target >= self.layout.blocks
                    || j.contains(target)
                {
                    return Err(BAD);
                }
                at += 8;
                if flags & SAME_UUID == 0 {
                    if at + 16 > size
                        || (desc[at..at + 16] != j.uuid && desc[at..at + 16] != [0; 16])
                    {
                        return Err(BAD);
                    }
                    at += 16;
                }
                records.push((target, pos, flags));
                remaining -= 1;
                pos = j.advance(pos);
                if flags & LAST != 0 {
                    break;
                }
            }
        }
        let mut buf = [0; MAX_BLOCK];
        let data = &mut buf[..size];
        for &(target, pos, flags) in &records[..committed] {
            self.read_at(self.layout.block_offset(j.base + pos), data)?;
            if flags & ESCAPE != 0 {
                put(data, 0, MAGIC);
            }
            if target == self.layout.first_block {
                let offset = 1024 % size;
                let candidate = &data[offset..offset + SECTOR_SIZE];
                if candidate[..12] != sb[..12] || candidate[20..] != sb[20..] {
                    return Err(VfsError::Unsupported);
                }
                // Only free counters may change. In particular block zero
                // also contains boot data on 2 and 4 KiB filesystems.
                for (i, sector) in data.chunks_exact(SECTOR_SIZE).enumerate() {
                    let number = self.layout.block_offset(target) / SECTOR_SIZE as u64 + i as u64;
                    if number != SUPER_SECTOR && sector != self.sector(number)? {
                        return Err(VfsError::Unsupported);
                    }
                }
                self.stage_at(1024 + 12, &candidate[12..20])?;
            } else {
                self.stage_at(self.layout.block_offset(target), data)?;
            }
        }
        Ok(())
    }

    fn recovery_bit(&self, set: bool) -> Result<(), VfsError> {
        let mut sb = [0; SECTOR_SIZE];
        self.device
            .read_sector(SUPER_SECTOR, &mut sb)
            .map_err(block_error)?;
        let flags = le32(&sb, 96);
        set32(
            &mut sb,
            96,
            if set {
                flags | RECOVER
            } else {
                flags & !RECOVER
            },
        );
        self.device
            .write_sector(SUPER_SECTOR, &sb)
            .map_err(block_error)
    }

    fn journal_head(&self, j: Journal, start: u32) -> Result<(), VfsError> {
        let sector = self.layout.block_offset(j.base) / SECTOR_SIZE as u64;
        let mut header = [0; SECTOR_SIZE];
        self.device
            .read_sector(sector, &mut header)
            .map_err(block_error)?;
        put(&mut header, 24, j.sequence);
        put(&mut header, 28, start);
        self.device
            .write_sector(sector, &header)
            .map_err(block_error)
    }

    fn checkpoint(&mut self, mut j: Journal) -> Result<(), VfsError> {
        for entry in &self.staged {
            let mut bytes = entry.bytes;
            if entry.number == SUPER_SECTOR {
                let flags = le32(&bytes, 96);
                set32(&mut bytes, 96, flags | RECOVER);
            }
            self.device
                .write_sector(entry.number, &bytes)
                .map_err(block_error)?;
        }
        j.sequence = j.sequence.wrapping_add(1);
        self.journal_head(j, 0)?;
        self.recovery_bit(false)?;
        self.journal = Some(j);
        Ok(())
    }

    pub(super) fn log_changes(&mut self, j: Journal) -> Result<(), VfsError> {
        let size = self.layout.block_size as usize;
        let mut targets = Vec::new();
        targets
            .try_reserve_exact(self.staged.len())
            .map_err(|_| VfsError::NoSpace)?;
        for sector in &self.staged {
            let block = (sector.number / (size / SECTOR_SIZE) as u64) as u32;
            if j.contains(block) {
                return Err(BAD);
            }
            if targets.last() != Some(&block) {
                targets.push(block);
            }
        }
        if targets.len() * (size / SECTOR_SIZE) > super::MAX_STAGED_SECTORS
            || targets.len() * 8 + 28 > size
            || targets.len() + 3 >= j.blocks as usize
        {
            return Err(VfsError::NoSpace);
        }
        let mut descriptor = [0; MAX_BLOCK];
        let desc = &mut descriptor[..size];
        put(desc, 0, MAGIC);
        put(desc, 4, DESCRIPTOR);
        put(desc, 8, j.sequence);
        desc[20..36].copy_from_slice(&j.uuid);
        let mut buf = [0; MAX_BLOCK];
        let data = &mut buf[..size];
        // While s_start is zero, old journal contents are ignored.
        for (i, &block) in targets.iter().enumerate() {
            self.read_at(self.layout.block_offset(block), data)?;
            if block == self.layout.first_block {
                let at = 1024 % size + 96;
                let flags = le32(data, at);
                set32(data, at, flags | RECOVER);
            }
            let at = if i == 0 { 12 } else { 28 + 8 * i };
            let mut flags = if i == 0 { 0 } else { SAME_UUID };
            if i + 1 == targets.len() {
                flags |= LAST;
            }
            if get(data, 0) == MAGIC {
                flags |= ESCAPE;
                put(data, 0, 0);
            }
            put(desc, at, block);
            put(desc, at + 4, flags);
            self.write_disk(j.base + 2 + i as u32, data)?;
        }
        self.write_disk(j.base + 1, desc)?;
        data.fill(0);
        put(data, 0, MAGIC);
        put(data, 4, COMMIT);
        put(data, 8, j.sequence);
        self.write_disk(j.base + 2 + targets.len() as u32, data)?;
        self.recovery_bit(true)?;
        self.journal_head(j, 1)?;
        self.checkpoint(j)
    }
}
