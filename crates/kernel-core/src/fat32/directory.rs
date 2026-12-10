use alloc::{string::String, vec::Vec};

use super::{
    le16, le32, Fat32, Inode, Metadata, NodeKind, Permissions, VfsError, DIRECTORY_BUFFER_BYTES,
    ROOT, SECTOR_SIZE,
};

const ENTRY_BYTES: usize = 32;
const ENTRIES_PER_SECTOR: usize = SECTOR_SIZE / ENTRY_BYTES;
const MAX_DIRECTORY_BYTES: usize = 65_536 * ENTRY_BYTES;
const MAX_LONG_SLOTS: usize = 20;
const UNITS_PER_SLOT: usize = 13;
const LONG_ATTR: u8 = 0x0f;
const ATTR_VOLUME: u8 = 0x08;
const ATTR_DIR: u8 = 0x10;
const ATTR_READ_ONLY: u8 = 0x01;
const ATTR_ARCHIVE: u8 = 0x20;
const DELETED: u8 = 0xe5;
const LONG_OFFSETS: [usize; UNITS_PER_SLOT] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

#[derive(Clone, Copy, Default)]
pub(super) struct Slot {
    sector: u32,
    index: u8,
}

impl Slot {
    pub(super) fn inode(self) -> Inode {
        u64::from(self.sector) * ENTRIES_PER_SECTOR as u64 + u64::from(self.index) + 2
    }

    fn from_inode(inode: Inode) -> Result<Self, VfsError> {
        let packed = inode.checked_sub(2).ok_or(VfsError::NotFound)?;
        let sector =
            u32::try_from(packed / ENTRIES_PER_SECTOR as u64).map_err(|_| VfsError::NotFound)?;
        Ok(Self {
            sector,
            index: (packed % ENTRIES_PER_SECTOR as u64) as u8,
        })
    }

    fn byte_offset(self) -> usize {
        usize::from(self.index) * ENTRY_BYTES
    }
}

pub(super) struct Record {
    pub(super) slot: Slot,
    pub(super) raw: [u8; ENTRY_BYTES],
    pub(super) name: String,
    long_slots: [Slot; MAX_LONG_SLOTS],
    long_count: usize,
}

impl Record {
    pub(super) fn kind(&self) -> NodeKind {
        if self.raw[11] & ATTR_DIR != 0 {
            NodeKind::Directory
        } else {
            NodeKind::File
        }
    }

    pub(super) fn read_only(&self) -> bool {
        self.raw[11] & ATTR_READ_ONLY != 0
    }

    pub(super) fn cluster(&self) -> u32 {
        (u32::from(le16(&self.raw, 20) & 0x0fff) << 16) | u32::from(le16(&self.raw, 26))
    }

    pub(super) fn len(&self) -> u32 {
        le32(&self.raw, 28)
    }

    pub(super) fn metadata(&self) -> Metadata {
        let kind = self.kind();
        let mode = Permissions::default_mode(kind);
        Metadata {
            inode: self.slot.inode(),
            kind,
            len: if kind == NodeKind::File {
                u64::from(self.len())
            } else {
                0
            },
            permissions: Permissions::root(if self.read_only() {
                mode & !0o222
            } else {
                mode
            }),
        }
    }

    pub(super) fn set_file(&mut self, cluster: u32, length: u32) {
        set_cluster(&mut self.raw, cluster);
        self.raw[28..32].copy_from_slice(&length.to_le_bytes());
        self.raw[11] |= ATTR_ARCHIVE;
    }
}

struct LongName {
    remaining: usize,
    count: usize,
    checksum: u8,
    units: [u16; MAX_LONG_SLOTS * UNITS_PER_SLOT],
    slots: [Slot; MAX_LONG_SLOTS],
}

impl LongName {
    fn new() -> Self {
        Self {
            remaining: 0,
            count: 0,
            checksum: 0,
            units: [0; MAX_LONG_SLOTS * UNITS_PER_SLOT],
            slots: [Slot::default(); MAX_LONG_SLOTS],
        }
    }

    fn add(&mut self, slot: Slot, raw: &[u8; ENTRY_BYTES]) {
        let sequence = usize::from(raw[0] & 0x1f);
        if raw[0] & 0x40 != 0 {
            self.remaining = sequence;
            self.count = sequence;
            self.checksum = raw[13];
        }
        if sequence == 0
            || sequence > MAX_LONG_SLOTS
            || sequence != self.remaining
            || raw[0] & 0xa0 != 0
            || raw[12] != 0
            || raw[13] != self.checksum
            || le16(raw, 26) != 0
        {
            self.count = 0;
            self.remaining = 0;
            return;
        }
        self.slots[sequence - 1] = slot;
        let start = (sequence - 1) * UNITS_PER_SLOT;
        for (index, offset) in LONG_OFFSETS.into_iter().enumerate() {
            self.units[start + index] = le16(raw, offset);
        }
        self.remaining -= 1;
    }

    fn name(&self, alias: &[u8]) -> Option<String> {
        if self.remaining != 0 || self.count == 0 || self.checksum != checksum(alias) {
            return None;
        }
        let units = &self.units[..self.count * UNITS_PER_SLOT];
        let length = units
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(units.len());
        if length == 0
            || length > 255
            || units[..length].contains(&0xffff)
            || (length < units.len() && units[length + 1..].iter().any(|&unit| unit != 0xffff))
        {
            return None;
        }
        String::from_utf16(&units[..length])
            .ok()
            .filter(|name| validate_name(name).is_ok())
    }
}

impl Fat32 {
    pub(super) fn record(&self, inode: Inode) -> Result<Record, VfsError> {
        let slot = Slot::from_inode(inode)?;
        if slot.sector < self.layout.data_start {
            return Err(VfsError::NotFound);
        }
        let data = self.read_sector(slot.sector)?;
        let start = slot.byte_offset();
        let raw: [u8; ENTRY_BYTES] = data[start..start + ENTRY_BYTES]
            .try_into()
            .expect("directory slot");
        if !is_short_entry(&raw) {
            return Err(VfsError::NotFound);
        }
        Ok(Record {
            slot,
            raw,
            name: String::new(),
            long_slots: [Slot::default(); MAX_LONG_SLOTS],
            long_count: 0,
        })
    }

    pub(super) fn write_slot(&self, slot: Slot, raw: &[u8; ENTRY_BYTES]) -> Result<(), VfsError> {
        let mut data = self.read_sector(slot.sector)?;
        let start = slot.byte_offset();
        data[start..start + ENTRY_BYTES].copy_from_slice(raw);
        self.write_sector(slot.sector, &data)
    }

    fn directory_chain(&self, inode: Inode) -> Result<Vec<u32>, VfsError> {
        let first = if inode == ROOT {
            self.layout.root
        } else {
            let record = self.record(inode)?;
            if record.kind() != NodeKind::Directory {
                return Err(VfsError::NotDirectory);
            }
            record.cluster()
        };
        if first == 0 {
            return Err(VfsError::CorruptFilesystem);
        }
        let chain = self.chain(first)?;
        if chain.len() * self.layout.cluster_bytes() > MAX_DIRECTORY_BYTES {
            return Err(VfsError::CorruptFilesystem);
        }
        Ok(chain)
    }

    pub(super) fn visit_directory(
        &self,
        inode: Inode,
        mut visit: impl FnMut(Record) -> Result<bool, VfsError>,
    ) -> Result<(), VfsError> {
        let chain = self.directory_chain(inode)?;
        let mut long = LongName::new();
        for cluster in chain {
            let start = self.data_sector(cluster);
            for sector in start..start + self.layout.cluster_sectors {
                let data = self.read_sector(sector)?;
                for (index, bytes) in data.chunks_exact(ENTRY_BYTES).enumerate() {
                    let raw: [u8; ENTRY_BYTES] = bytes.try_into().expect("directory slot");
                    let slot = Slot {
                        sector,
                        index: index as u8,
                    };
                    if raw[0] == 0 {
                        return Ok(());
                    }
                    if raw[0] != DELETED && raw[11] == LONG_ATTR {
                        long.add(slot, &raw);
                        continue;
                    }
                    if is_short_entry(&raw) {
                        let decoded = long.name(&raw[..11]);
                        let long_count = if decoded.is_some() { long.count } else { 0 };
                        let name = decoded.unwrap_or_else(|| short_name(&raw));
                        if visit(Record {
                            slot,
                            raw,
                            name,
                            long_slots: long.slots,
                            long_count,
                        })? {
                            return Ok(());
                        }
                    }
                    long.count = 0;
                    long.remaining = 0;
                }
            }
        }
        Ok(())
    }

    pub(super) fn find(&self, parent: Inode, name: &str) -> Result<Record, VfsError> {
        let mut found = None;
        self.visit_directory(parent, |record| {
            if same_name(&record.name, name) || same_name(&short_name(&record.raw), name) {
                found = Some(record);
                return Ok(true);
            }
            Ok(false)
        })?;
        found.ok_or(VfsError::NotFound)
    }

    fn reserve_slots(
        &mut self,
        parent: Inode,
        count: usize,
    ) -> Result<[Slot; MAX_LONG_SLOTS + 1], VfsError> {
        let mut chain = self.directory_chain(parent)?;
        let mut slots = [Slot::default(); MAX_LONG_SLOTS + 1];
        let mut consecutive = 0;
        let mut end_marker = false;
        let capacity = chain.len() * self.layout.cluster_bytes();
        for offset in (0..capacity).step_by(SECTOR_SIZE) {
            let (sector, _) = self.sector_at(&chain, offset)?;
            let data = self.read_sector(sector)?;
            for index in 0..ENTRIES_PER_SECTOR {
                let first = data[index * ENTRY_BYTES];
                end_marker |= first == 0;
                if !end_marker && first != DELETED {
                    consecutive = 0;
                    continue;
                }
                slots[consecutive] = Slot {
                    sector,
                    index: index as u8,
                };
                consecutive += 1;
                if consecutive == count {
                    let following = offset + (index + 1) * ENTRY_BYTES;
                    if end_marker {
                        for &slot in &slots[..count] {
                            self.write_slot(slot, &[0; ENTRY_BYTES])?;
                        }
                        if following < capacity {
                            let (sector, offset) = self.sector_at(&chain, following)?;
                            self.write_slot(
                                Slot {
                                    sector,
                                    index: (offset / ENTRY_BYTES) as u8,
                                },
                                &[0; ENTRY_BYTES],
                            )?;
                        }
                    }
                    return Ok(slots);
                }
            }
        }

        if end_marker {
            for &slot in &slots[..consecutive] {
                self.write_slot(slot, &[0; ENTRY_BYTES])?;
            }
        }
        let bytes = (count - consecutive) * ENTRY_BYTES;
        let needed = chain.len() + bytes.div_ceil(self.layout.cluster_bytes());
        if needed * self.layout.cluster_bytes() > MAX_DIRECTORY_BYTES {
            return Err(VfsError::NoSpace);
        }
        self.grow(&mut chain, needed)?;
        for (index, slot) in slots[consecutive..count].iter_mut().enumerate() {
            let (sector, offset) = self.sector_at(&chain, capacity + index * ENTRY_BYTES)?;
            *slot = Slot {
                sector,
                index: (offset / ENTRY_BYTES) as u8,
            };
        }
        Ok(slots)
    }

    pub(super) fn create_entry(
        &mut self,
        parent: Inode,
        name: &str,
        kind: NodeKind,
        mode: u16,
    ) -> Result<Inode, VfsError> {
        validate_name(name)?;
        if parent != ROOT && self.record(parent)?.read_only() {
            return Err(VfsError::ReadOnly);
        }
        let mut aliases = Vec::new();
        self.visit_directory(parent, |record| {
            if same_name(&record.name, name) || same_name(&short_name(&record.raw), name) {
                return Err(VfsError::AlreadyExists);
            }
            if aliases.len() >= DIRECTORY_BUFFER_BYTES / 11 {
                return Err(VfsError::NoSpace);
            }
            aliases.try_reserve(1).map_err(|_| VfsError::NoSpace)?;
            aliases.push(record.raw[..11].try_into().expect("short alias"));
            Ok(false)
        })?;
        aliases.sort_unstable();
        let alias = unique_alias(name, &aliases)?;
        let mut raw = short_entry(alias, kind, 0);
        if mode & 0o222 == 0 {
            raw[11] |= ATTR_READ_ONLY;
        }
        let mut units = [0xffff; MAX_LONG_SLOTS * UNITS_PER_SLOT];
        let length = name.encode_utf16().count();
        let long_count = if short_name(&raw) == name {
            0
        } else {
            length.div_ceil(UNITS_PER_SLOT)
        };
        if long_count != 0 {
            for (output, unit) in units.iter_mut().zip(name.encode_utf16()) {
                *output = unit;
            }
            units[length] = 0;
        }
        let slots = self.reserve_slots(parent, long_count + 1)?;
        let cluster = if kind == NodeKind::Directory {
            let parent_cluster = if parent == ROOT {
                0
            } else {
                self.record(parent)?.cluster()
            };
            let cluster = self.allocate()?;
            let sector = self.data_sector(cluster);
            let mut first = [0; SECTOR_SIZE];
            first[..ENTRY_BYTES].copy_from_slice(&short_entry(*b".          ", kind, cluster));
            first[ENTRY_BYTES..2 * ENTRY_BYTES].copy_from_slice(&short_entry(
                *b"..         ",
                kind,
                parent_cluster,
            ));
            if let Err(error) = self.write_sector(sector, &first) {
                let _ = self.release(&[cluster]);
                return Err(error);
            }
            set_cluster(&mut raw, cluster);
            Some(cluster)
        } else {
            None
        };
        let result = (|| {
            for (index, &slot) in slots[..long_count].iter().enumerate() {
                let sequence = long_count - index;
                let mut long = [0; ENTRY_BYTES];
                long[0] = sequence as u8 | if index == 0 { 0x40 } else { 0 };
                long[11] = LONG_ATTR;
                long[13] = checksum(&alias);
                let start = (sequence - 1) * UNITS_PER_SLOT;
                for (unit, offset) in LONG_OFFSETS.into_iter().enumerate() {
                    long[offset..offset + 2].copy_from_slice(&units[start + unit].to_le_bytes());
                }
                self.write_slot(slot, &long)?;
            }
            let slot = slots[long_count];
            self.write_slot(slot, &raw)?;
            Ok(slot.inode())
        })();
        if result.is_err() {
            if let Some(cluster) = cluster {
                let _ = self.release(&[cluster]);
            }
        }
        result
    }

    pub(super) fn remove_entry(&mut self, parent: Inode, name: &str) -> Result<(), VfsError> {
        if parent != ROOT && self.record(parent)?.read_only() {
            return Err(VfsError::ReadOnly);
        }
        let mut record = self.find(parent, name)?;
        if record.read_only() {
            return Err(VfsError::ReadOnly);
        }
        let directory = record.kind() == NodeKind::Directory;
        if directory {
            self.visit_directory(record.slot.inode(), |_| Err(VfsError::DirectoryNotEmpty))?;
        }
        let chain = if directory {
            self.directory_chain(record.slot.inode())?
        } else {
            self.file_chain(&record)?
        };
        // Hide the short entry before releasing data clusters.
        record.raw[0] = DELETED;
        self.write_slot(record.slot, &record.raw)?;
        let mut deleted = [0; ENTRY_BYTES];
        deleted[0] = DELETED;
        for &slot in &record.long_slots[..record.long_count] {
            self.write_slot(slot, &deleted)?;
        }
        self.release(&chain)
    }
}

fn is_short_entry(raw: &[u8; ENTRY_BYTES]) -> bool {
    !matches!(raw[0], 0 | DELETED)
        && raw[11] & ATTR_VOLUME == 0
        && &raw[..11] != b".          "
        && &raw[..11] != b"..         "
}

fn set_cluster(raw: &mut [u8; ENTRY_BYTES], cluster: u32) {
    raw[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    raw[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
}

fn short_entry(alias: [u8; 11], kind: NodeKind, cluster: u32) -> [u8; ENTRY_BYTES] {
    let mut raw = [0; ENTRY_BYTES];
    raw[..11].copy_from_slice(&alias);
    raw[11] = if kind == NodeKind::Directory {
        ATTR_DIR
    } else {
        ATTR_ARCHIVE
    };
    for offset in [16, 18, 24] {
        raw[offset..offset + 2].copy_from_slice(&0x0021u16.to_le_bytes()); // January 1, 1980
    }
    set_cluster(&mut raw, cluster);
    raw
}

fn short_name(raw: &[u8; ENTRY_BYTES]) -> String {
    let mut name = String::new();
    for (field, lowercase) in [
        (&raw[..8], raw[12] & 8 != 0),
        (&raw[8..11], raw[12] & 16 != 0),
    ] {
        let end = field
            .iter()
            .rposition(|&byte| byte != b' ')
            .map_or(0, |index| index + 1);
        if field.len() == 3 && end > 0 {
            name.push('.');
        }
        for &code in &field[..end] {
            let code = if code == 0x05 { 0xe5 } else { code };
            name.push(char::from(if lowercase {
                code.to_ascii_lowercase()
            } else {
                code
            }));
        }
    }
    name
}

fn same_name(left: &str, right: &str) -> bool {
    left.chars()
        .flat_map(char::to_uppercase)
        .eq(right.chars().flat_map(char::to_uppercase))
}

fn checksum(alias: &[u8]) -> u8 {
    alias
        .iter()
        .fold(0u8, |sum, &byte| sum.rotate_right(1).wrapping_add(byte))
}

fn validate_name(name: &str) -> Result<(), VfsError> {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return Err(VfsError::InvalidName);
    }
    if name.encode_utf16().count() > 255 {
        return Err(VfsError::NameTooLong);
    }
    Ok(())
}

fn short_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'()-@^_`{}~".contains(&byte)
}

fn unique_alias(name: &str, used: &[[u8; 11]]) -> Result<[u8; 11], VfsError> {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let sanitize = |byte: u8| {
        if short_character(byte) {
            byte.to_ascii_uppercase()
        } else {
            b'_'
        }
    };
    let mut alias = [b' '; 11];
    for (byte, output) in extension.bytes().zip(&mut alias[8..]) {
        *output = sanitize(byte);
    }
    if !stem.is_empty()
        && stem.len() <= 8
        && extension.len() <= 3
        && stem.bytes().chain(extension.bytes()).all(short_character)
    {
        for (byte, output) in stem.bytes().zip(&mut alias[..8]) {
            *output = sanitize(byte);
        }
        if used.binary_search(&alias).is_err() {
            return Ok(alias);
        }
    }
    for number in 1..=999_999u32 {
        let mut digits = [0; 6];
        let mut current = number;
        let mut start = digits.len();
        while current != 0 {
            start -= 1;
            digits[start] = b'0' + (current % 10) as u8;
            current /= 10;
        }
        let suffix = &digits[start..];
        let limit = 7 - suffix.len();
        alias[..8].fill(b' ');
        let mut prefix = 0;
        for byte in stem
            .bytes()
            .filter(|&byte| !matches!(byte, b' ' | b'.'))
            .take(limit)
        {
            alias[prefix] = sanitize(byte);
            prefix += 1;
        }
        if prefix == 0 {
            alias[0] = b'_';
            prefix = 1;
        }
        alias[prefix] = b'~';
        alias[prefix + 1..prefix + 1 + suffix.len()].copy_from_slice(suffix);
        if used.binary_search(&alias).is_err() {
            return Ok(alias);
        }
    }
    Err(VfsError::NoSpace)
}
