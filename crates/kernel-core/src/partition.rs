//! Partition discovery and sector-bounded views over a shared block device.

use crate::block::{BlockDevice, BlockError, SECTOR_SIZE};
use alloc::{sync::Arc, vec::Vec};

const MBR_ENTRY_OFFSET: usize = 446;
const MBR_ENTRY_SIZE: usize = 16;
const MAX_LOGICAL_PARTITIONS: usize = 128;
const MAX_GPT_TABLE_BYTES: usize = 128 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Partition {
    pub number: u32,
    pub start: u64,
    pub sectors: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartitionError {
    Io(BlockError),
    Invalid,
    TooLarge,
}

impl From<BlockError> for PartitionError {
    fn from(error: BlockError) -> Self {
        Self::Io(error)
    }
}

/// A missing partition table leaves the whole device available for probing.
pub fn discover(device: &dyn BlockDevice) -> Result<Option<Vec<Partition>>, PartitionError> {
    let mut sector = [0; SECTOR_SIZE];
    device.read_sector(0, &mut sector)?;
    if sector[510..] != [0x55, 0xAA] {
        return Ok(None);
    }

    let entries = mbr_entries(&sector);
    if entries.iter().any(|entry| entry.kind == 0xEE) {
        let last = device
            .sector_count()
            .checked_sub(1)
            .ok_or(PartitionError::Invalid)?;
        return parse_gpt(device, 1, last)
            .or_else(|_| parse_gpt(device, last, 1))
            .map(Some);
    }
    match parse_mbr(device, entries) {
        Ok(partitions) if !partitions.is_empty() => Ok(Some(partitions)),
        Ok(_) => Ok(None),
        Err(PartitionError::Invalid)
            if crate::fat32::is_volume_boot_sector(&sector, device.sector_count()) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub struct PartitionDevice {
    device: Arc<dyn BlockDevice>,
    partition: Partition,
}

impl PartitionDevice {
    pub fn new(device: Arc<dyn BlockDevice>, partition: Partition) -> Result<Self, PartitionError> {
        checked_end(partition.start, partition.sectors, device.sector_count())?;
        Ok(Self { device, partition })
    }

    fn translate(&self, sector: u64) -> Result<u64, BlockError> {
        if sector >= self.partition.sectors {
            return Err(BlockError::OutOfRange);
        }
        Ok(self.partition.start + sector)
    }
}

impl BlockDevice for PartitionDevice {
    fn sector_count(&self) -> u64 {
        self.partition.sectors
    }

    fn read_sector(&self, sector: u64, buffer: &mut [u8; SECTOR_SIZE]) -> Result<(), BlockError> {
        self.device.read_sector(self.translate(sector)?, buffer)
    }

    fn write_sector(&self, sector: u64, buffer: &[u8; SECTOR_SIZE]) -> Result<(), BlockError> {
        self.device.write_sector(self.translate(sector)?, buffer)
    }
}

#[derive(Clone, Copy)]
struct MbrEntry {
    kind: u8,
    start: u64,
    sectors: u64,
}

impl MbrEntry {
    fn extended(self) -> bool {
        matches!(self.kind, 0x05 | 0x0F | 0x85)
    }
}

fn mbr_entries(sector: &[u8; SECTOR_SIZE]) -> [MbrEntry; 4] {
    core::array::from_fn(|index| {
        let entry = MBR_ENTRY_OFFSET + index * MBR_ENTRY_SIZE;
        MbrEntry {
            kind: sector[entry + 4],
            start: read_u32(sector, entry + 8) as u64,
            sectors: read_u32(sector, entry + 12) as u64,
        }
    })
}

fn parse_mbr(
    device: &dyn BlockDevice,
    entries: [MbrEntry; 4],
) -> Result<Vec<Partition>, PartitionError> {
    let mut primary = Vec::new();
    let mut extended = None;
    for (index, entry) in entries.into_iter().enumerate() {
        if entry.kind == 0 {
            continue;
        }
        if entry.start == 0 {
            return Err(PartitionError::Invalid);
        }
        let end = checked_end(entry.start, entry.sectors, device.sector_count())?;
        let partition = Partition {
            number: index as u32 + 1,
            start: entry.start,
            sectors: entry.sectors,
        };
        if entry.extended() && extended.replace((partition, end)).is_some() {
            return Err(PartitionError::Invalid);
        }
        primary.push(partition);
    }
    ensure_disjoint(&mut primary)?;

    if let Some((container, end)) = extended {
        primary.retain(|entry| entry.number != container.number);
        parse_ebr(device, container.start, end, &mut primary)?;
    }
    primary.sort_unstable_by_key(|entry| entry.number);
    Ok(primary)
}

fn parse_ebr(
    device: &dyn BlockDevice,
    base: u64,
    limit: u64,
    partitions: &mut Vec<Partition>,
) -> Result<(), PartitionError> {
    let mut visited = Vec::new();
    let mut current = base;
    let mut sector = [0; SECTOR_SIZE];
    let logical_start = partitions.len();
    loop {
        if visited.len() == MAX_LOGICAL_PARTITIONS {
            return Err(PartitionError::TooLarge);
        }
        if current < base || current >= limit || visited.contains(&current) {
            return Err(PartitionError::Invalid);
        }
        visited.push(current);
        device.read_sector(current, &mut sector)?;
        if sector[510..] != [0x55, 0xAA] {
            return Err(PartitionError::Invalid);
        }

        let [data, link, spare_one, spare_two] = mbr_entries(&sector);
        if data.kind == 0
            || data.extended()
            || data.start == 0
            || spare_one.kind != 0
            || spare_two.kind != 0
        {
            return Err(PartitionError::Invalid);
        }
        let start = current
            .checked_add(data.start)
            .ok_or(PartitionError::Invalid)?;
        checked_end(start, data.sectors, limit)?;
        partitions.push(Partition {
            number: 4 + visited.len() as u32,
            start,
            sectors: data.sectors,
        });

        if link.kind == 0 {
            break;
        }
        if !link.extended() {
            return Err(PartitionError::Invalid);
        }
        current = base
            .checked_add(link.start)
            .ok_or(PartitionError::Invalid)?;
        checked_end(current, link.sectors, limit)?;
    }

    let logical = &mut partitions[logical_start..];
    ensure_disjoint(logical)?;
    for partition in logical {
        if visited
            .iter()
            .any(|ebr| *ebr >= partition.start && *ebr < partition.start + partition.sectors)
        {
            return Err(PartitionError::Invalid);
        }
    }
    Ok(())
}

fn parse_gpt(
    device: &dyn BlockDevice,
    header_lba: u64,
    alternate_lba: u64,
) -> Result<Vec<Partition>, PartitionError> {
    let mut header = [0; SECTOR_SIZE];
    device.read_sector(header_lba, &mut header)?;
    let header_size = read_u32(&header, 12) as usize;
    if &header[..8] != b"EFI PART"
        || read_u32(&header, 8) != 0x0001_0000
        || !(92..=SECTOR_SIZE).contains(&header_size)
        || read_u64(&header, 24) != header_lba
        || read_u64(&header, 32) != alternate_lba
    {
        return Err(PartitionError::Invalid);
    }
    let expected_header = read_u32(&header, 16);
    header[16..20].fill(0);
    if crc32(&header[..header_size]) != expected_header {
        return Err(PartitionError::Invalid);
    }

    let first = read_u64(&header, 40);
    let last = read_u64(&header, 48);
    let canonical_last = device
        .sector_count()
        .checked_sub(1)
        .ok_or(PartitionError::Invalid)?;
    if first < 2 || last < first || last >= canonical_last {
        return Err(PartitionError::Invalid);
    }

    let table_start = read_u64(&header, 72);
    let count = read_u32(&header, 80) as usize;
    let entry_size = read_u32(&header, 84) as usize;
    if count == 0 || entry_size < 128 || entry_size % 128 != 0 || table_start < 2 {
        return Err(PartitionError::Invalid);
    }
    let bytes = count
        .checked_mul(entry_size)
        .filter(|&bytes| bytes <= MAX_GPT_TABLE_BYTES)
        .ok_or(PartitionError::TooLarge)?;
    let sectors = bytes.div_ceil(SECTOR_SIZE);
    let table_end = checked_end(table_start, sectors as u64, canonical_last)?;
    if !(table_end <= first || table_start > last) {
        return Err(PartitionError::Invalid);
    }

    let mut table = Vec::new();
    table
        .try_reserve_exact(sectors * SECTOR_SIZE)
        .map_err(|_| PartitionError::TooLarge)?;
    let mut sector = [0; SECTOR_SIZE];
    for lba in table_start..table_end {
        device.read_sector(lba, &mut sector)?;
        table.extend_from_slice(&sector);
    }
    table.truncate(bytes);
    if crc32(&table) != read_u32(&header, 88) {
        return Err(PartitionError::Invalid);
    }

    let mut partitions = Vec::new();
    for (index, entry) in table.chunks_exact(entry_size).enumerate() {
        if entry[..16] == [0; 16] {
            continue;
        }
        let start = read_u64(entry, 32);
        let end = read_u64(entry, 40);
        if start < first || end < start || end > last {
            return Err(PartitionError::Invalid);
        }
        partitions.push(Partition {
            number: index as u32 + 1,
            start,
            sectors: end - start + 1,
        });
    }
    ensure_disjoint(&mut partitions)?;
    partitions.sort_unstable_by_key(|entry| entry.number);
    Ok(partitions)
}

fn checked_end(start: u64, sectors: u64, limit: u64) -> Result<u64, PartitionError> {
    if sectors == 0 {
        return Err(PartitionError::Invalid);
    }
    start
        .checked_add(sectors)
        .filter(|&end| end <= limit)
        .ok_or(PartitionError::Invalid)
}

fn ensure_disjoint(partitions: &mut [Partition]) -> Result<(), PartitionError> {
    partitions.sort_unstable_by_key(|entry| entry.start);
    if partitions
        .windows(2)
        .any(|pair| pair[0].start + pair[0].sectors > pair[1].start)
    {
        return Err(PartitionError::Invalid);
    }
    Ok(())
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let low_bit = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xEDB8_8320 & low_bit);
        }
    }
    !crc
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use std::sync::Mutex;

    struct Memory(Mutex<Vec<[u8; SECTOR_SIZE]>>);

    impl BlockDevice for Memory {
        fn sector_count(&self) -> u64 {
            self.0.lock().unwrap().len() as u64
        }

        fn read_sector(
            &self,
            sector: u64,
            buffer: &mut [u8; SECTOR_SIZE],
        ) -> Result<(), BlockError> {
            *buffer = *self
                .0
                .lock()
                .unwrap()
                .get(sector as usize)
                .ok_or(BlockError::OutOfRange)?;
            Ok(())
        }

        fn write_sector(&self, sector: u64, buffer: &[u8; SECTOR_SIZE]) -> Result<(), BlockError> {
            *self
                .0
                .lock()
                .unwrap()
                .get_mut(sector as usize)
                .ok_or(BlockError::OutOfRange)? = *buffer;
            Ok(())
        }
    }

    fn set_mbr_entry(sector: &mut [u8; SECTOR_SIZE], index: usize, kind: u8, start: u32, len: u32) {
        let offset = MBR_ENTRY_OFFSET + index * MBR_ENTRY_SIZE;
        sector[510..].copy_from_slice(&[0x55, 0xAA]);
        sector[offset + 4] = kind;
        sector[offset + 8..offset + 12].copy_from_slice(&start.to_le_bytes());
        sector[offset + 12..offset + 16].copy_from_slice(&len.to_le_bytes());
    }

    #[test]
    fn discovers_primary_and_logical_mbr_partitions_and_rejects_cycles() {
        let mut disk = vec![[0; SECTOR_SIZE]; 128];
        set_mbr_entry(&mut disk[0], 0, 0x83, 2, 8);
        set_mbr_entry(&mut disk[0], 1, 0x0F, 16, 100);
        set_mbr_entry(&mut disk[16], 0, 0x83, 1, 9);
        set_mbr_entry(&mut disk[16], 1, 0x0F, 20, 50);
        set_mbr_entry(&mut disk[36], 0, 0x83, 1, 12);
        let memory = Memory(Mutex::new(disk));
        let parts = discover(&memory).unwrap().unwrap();
        assert_eq!(
            parts,
            [
                Partition {
                    number: 1,
                    start: 2,
                    sectors: 8
                },
                Partition {
                    number: 5,
                    start: 17,
                    sectors: 9
                },
                Partition {
                    number: 6,
                    start: 37,
                    sectors: 12
                },
            ]
        );
        set_mbr_entry(&mut memory.0.lock().unwrap()[36], 1, 0x0F, 0, 100);
        assert_eq!(discover(&memory), Err(PartitionError::Invalid));
    }

    #[test]
    fn gpt_crc_and_backup_are_checked() {
        let mut disk = vec![[0; SECTOR_SIZE]; 128];
        set_mbr_entry(&mut disk[0], 0, 0xEE, 1, 127);
        let mut table = [0; SECTOR_SIZE];
        table[0] = 1;
        table[32..40].copy_from_slice(&20u64.to_le_bytes());
        table[40..48].copy_from_slice(&31u64.to_le_bytes());
        disk[2] = table;
        disk[126] = table;
        for (header, alternate, entries) in [(1usize, 127u64, 2u64), (127, 1, 126)] {
            let bytes = &mut disk[header];
            bytes[..8].copy_from_slice(b"EFI PART");
            bytes[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
            bytes[12..16].copy_from_slice(&92u32.to_le_bytes());
            bytes[24..32].copy_from_slice(&(header as u64).to_le_bytes());
            bytes[32..40].copy_from_slice(&alternate.to_le_bytes());
            bytes[40..48].copy_from_slice(&3u64.to_le_bytes());
            bytes[48..56].copy_from_slice(&125u64.to_le_bytes());
            bytes[72..80].copy_from_slice(&entries.to_le_bytes());
            bytes[80..84].copy_from_slice(&4u32.to_le_bytes());
            bytes[84..88].copy_from_slice(&128u32.to_le_bytes());
            bytes[88..92].copy_from_slice(&crc32(&table).to_le_bytes());
            let checksum = crc32(&bytes[..92]);
            bytes[16..20].copy_from_slice(&checksum.to_le_bytes());
        }
        let memory = Memory(Mutex::new(disk));
        let expected = [Partition {
            number: 1,
            start: 20,
            sectors: 12,
        }];
        assert_eq!(discover(&memory).unwrap().unwrap(), expected);
        memory.0.lock().unwrap()[2][0] ^= 1;
        assert_eq!(discover(&memory).unwrap().unwrap(), expected);
        memory.0.lock().unwrap()[127][16] ^= 1;
        assert_eq!(discover(&memory), Err(PartitionError::Invalid));
    }

    #[test]
    fn view_never_reads_or_writes_outside_partition() {
        let memory = Arc::new(Memory(Mutex::new(vec![[0; SECTOR_SIZE]; 8])));
        let view = PartitionDevice::new(
            memory.clone(),
            Partition {
                number: 1,
                start: 2,
                sectors: 3,
            },
        )
        .unwrap();
        assert_eq!(discover(&*memory).unwrap(), None);
        view.write_sector(2, &[7; SECTOR_SIZE]).unwrap();
        assert_eq!(
            view.write_sector(3, &[9; SECTOR_SIZE]),
            Err(BlockError::OutOfRange)
        );
        let mut sector = [0; SECTOR_SIZE];
        assert_eq!(
            view.read_sector(u64::MAX, &mut sector),
            Err(BlockError::OutOfRange)
        );
        memory.read_sector(4, &mut sector).unwrap();
        assert_eq!(sector, [7; SECTOR_SIZE]);
        memory.read_sector(5, &mut sector).unwrap();
        assert_eq!(sector, [0; SECTOR_SIZE]);
    }
}
