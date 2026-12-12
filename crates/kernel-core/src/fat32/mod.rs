//! Sector-based FAT32 backend. Directory entries supply stable vnode identities
//! for the lifetime of an open file, which VFS protects from unlink.
mod directory;

use alloc::{boxed::Box, vec::Vec};

use crate::{
    block::{BlockDevice, BlockError, SECTOR_SIZE},
    vfs::{DirEntry, FileSystem, Inode, Metadata, NodeKind, Owner, Permissions, VfsError},
};

use self::directory::Record;

const ROOT: Inode = 1;
const EOC: u32 = 0x0fff_fff8;
const MASK: u32 = 0x0fff_ffff;
// A cluster chain index must fit within the current kernel heap budget.
const MAX_CHAIN_CLUSTERS: usize = 65_536;
const DIRECTORY_BUFFER_BYTES: usize = 256 * 1024;

struct Layout {
    sectors: u32,
    cluster_sectors: u32,
    reserved: u32,
    fat_sectors: u32,
    fat_count: u32,
    active_fat: Option<u32>,
    data_start: u32,
    last_cluster: u32,
    root: u32,
    info: u32,
    backup: u32,
}

impl Layout {
    fn parse(boot: &[u8; SECTOR_SIZE], available: u64) -> Result<Self, VfsError> {
        let clusters = u32::from(boot[13]);
        let reserved = u32::from(le16(boot, 14));
        let fat_count = u32::from(boot[16]);
        let sectors = le32(boot, 32);
        let fat_sectors = le32(boot, 36);
        let flags = le16(boot, 40);
        let root = le32(boot, 44);
        let info = u32::from(le16(boot, 48));
        let backup = u32::from(le16(boot, 50));
        let active_fat = (flags & 0x80 != 0).then_some(u32::from(flags & 0x0f));

        if !matches!(boot[0], 0xeb | 0xe9)
            || boot[510..] != [0x55, 0xaa]
            || le16(boot, 11) as usize != SECTOR_SIZE
            || !clusters.is_power_of_two()
            || clusters > 64
            || reserved == 0
            || !matches!(fat_count, 1 | 2)
            || le16(boot, 17) != 0
            || le16(boot, 19) != 0
            || le16(boot, 22) != 0
            || le16(boot, 42) != 0
            || fat_sectors == 0
            || u64::from(sectors) > available
            || active_fat.is_some_and(|fat| fat >= fat_count)
        {
            return Err(VfsError::CorruptFilesystem);
        }
        let data_start = fat_sectors
            .checked_mul(fat_count)
            .and_then(|length| length.checked_add(reserved))
            .filter(|&start| start < sectors)
            .ok_or(VfsError::CorruptFilesystem)?;
        let count = (sectors - data_start) / clusters;
        let last_cluster = count + 1;
        if !(65_525..=0x0fff_ffed).contains(&count)
            || u64::from(fat_sectors) * (SECTOR_SIZE as u64 / 4) <= u64::from(last_cluster)
            || !(2..=last_cluster).contains(&root)
        {
            return Err(VfsError::CorruptFilesystem);
        }
        Ok(Self {
            sectors,
            cluster_sectors: clusters,
            reserved,
            fat_sectors,
            fat_count,
            active_fat,
            data_start,
            last_cluster,
            root,
            info,
            backup,
        })
    }

    fn cluster_bytes(&self) -> usize {
        self.cluster_sectors as usize * SECTOR_SIZE
    }

    fn contains_cluster(&self, cluster: u32) -> bool {
        (2..=self.last_cluster).contains(&cluster)
    }
}

/// A signed FAT boot sector can structurally resemble an MBR.
pub(crate) fn is_volume_boot_sector(boot: &[u8; SECTOR_SIZE], available: u64) -> bool {
    Layout::parse(boot, available).is_ok()
}

pub struct Fat32 {
    device: Box<dyn BlockDevice>,
    layout: Layout,
    free_hint: u32,
    invalidated_summary: bool,
}

impl Fat32 {
    pub fn mount(device: Box<dyn BlockDevice>) -> Result<Self, VfsError> {
        let mut boot = [0; SECTOR_SIZE];
        device.read_sector(0, &mut boot).map_err(block_error)?;
        let layout = Layout::parse(&boot, device.sector_count())?;
        let fs = Self {
            device,
            layout,
            free_hint: 2,
            invalidated_summary: false,
        };
        fs.chain(fs.layout.root)?;
        Ok(fs)
    }

    fn read_sector(&self, sector: u32) -> Result<[u8; SECTOR_SIZE], VfsError> {
        if sector >= self.layout.sectors {
            return Err(VfsError::CorruptFilesystem);
        }
        let mut data = [0; SECTOR_SIZE];
        self.device
            .read_sector(u64::from(sector), &mut data)
            .map_err(block_error)?;
        Ok(data)
    }

    fn write_sector(&self, sector: u32, data: &[u8; SECTOR_SIZE]) -> Result<(), VfsError> {
        if sector >= self.layout.sectors {
            return Err(VfsError::CorruptFilesystem);
        }
        self.device
            .write_sector(u64::from(sector), data)
            .map_err(block_error)
    }

    fn data_sector(&self, cluster: u32) -> u32 {
        debug_assert!(self.layout.contains_cluster(cluster));
        self.layout.data_start + (cluster - 2) * self.layout.cluster_sectors
    }

    fn fat_position(&self, fat: u32, cluster: u32) -> (u32, usize) {
        let bytes = u64::from(cluster) * 4;
        let sector = self.layout.reserved
            + fat * self.layout.fat_sectors
            + (bytes / SECTOR_SIZE as u64) as u32;
        (sector, (bytes % SECTOR_SIZE as u64) as usize)
    }

    fn fat_value(&self, cluster: u32) -> Result<u32, VfsError> {
        let (sector, offset) = self.fat_position(self.layout.active_fat.unwrap_or(0), cluster);
        Ok(le32(&self.read_sector(sector)?, offset) & MASK)
    }

    fn set_fat(&self, cluster: u32, value: u32) -> Result<(), VfsError> {
        let copies = match self.layout.active_fat {
            Some(fat) => fat..fat + 1,
            None => 0..self.layout.fat_count,
        };
        for fat in copies {
            let (sector, offset) = self.fat_position(fat, cluster);
            let mut data = self.read_sector(sector)?;
            let previous = le32(&data, offset);
            data[offset..offset + 4].copy_from_slice(&((previous & !MASK) | value).to_le_bytes());
            self.write_sector(sector, &data)?;
        }
        Ok(())
    }

    fn chain(&self, first: u32) -> Result<Vec<u32>, VfsError> {
        let mut chain = Vec::new();
        if first == 0 {
            return Ok(chain);
        }
        let mut cluster = first;
        let mut checkpoint = first;
        let mut span = 1;
        let mut distance = 0;
        loop {
            if !self.layout.contains_cluster(cluster) {
                return Err(VfsError::CorruptFilesystem);
            }
            if chain.len() == MAX_CHAIN_CLUSTERS {
                return Err(VfsError::NoSpace);
            }
            chain.try_reserve(1).map_err(|_| VfsError::NoSpace)?;
            chain.push(cluster);
            let next = self.fat_value(cluster)?;
            if next >= EOC {
                return Ok(chain);
            }
            // Brent's cycle detection avoids a second allocation or repeated scans.
            distance += 1;
            if next == checkpoint {
                return Err(VfsError::CorruptFilesystem);
            }
            if distance == span {
                checkpoint = next;
                span *= 2;
                distance = 0;
            }
            cluster = next;
        }
    }

    fn file_chain(&self, record: &Record) -> Result<Vec<u32>, VfsError> {
        let chain = self.chain(record.cluster())?;
        if chain.len() < (record.len() as usize).div_ceil(self.layout.cluster_bytes()) {
            return Err(VfsError::CorruptFilesystem);
        }
        Ok(chain)
    }

    fn invalidate_summary(&mut self) -> Result<(), VfsError> {
        if self.invalidated_summary {
            return Ok(());
        }
        let info = self.layout.info;
        if (1..self.layout.reserved).contains(&info) {
            let backup = self.layout.backup;
            let backup_info = (backup != 0).then_some(backup + info);
            for sector in [Some(info), backup_info].into_iter().flatten() {
                if sector >= self.layout.reserved {
                    continue;
                }
                let mut summary = self.read_sector(sector)?;
                if le32(&summary, 0) == 0x4161_5252
                    && le32(&summary, 484) == 0x6141_7272
                    && le32(&summary, 508) == 0xaa55_0000
                {
                    // Unknown is a valid FAT32 FSInfo value. Other systems can
                    // recompute it after allocations and frees on this mount.
                    summary[488..496].fill(0xff);
                    self.write_sector(sector, &summary)?;
                }
            }
        }
        self.invalidated_summary = true;
        Ok(())
    }

    fn find_free(&self) -> Result<u32, VfsError> {
        let fat = self.layout.active_fat.unwrap_or(0);
        let mut cached_sector = u32::MAX;
        let mut data = [0; SECTOR_SIZE];
        for cluster in (self.free_hint..=self.layout.last_cluster).chain(2..self.free_hint) {
            let (sector, offset) = self.fat_position(fat, cluster);
            if cached_sector != sector {
                data = self.read_sector(sector)?;
                cached_sector = sector;
            }
            if le32(&data, offset) & MASK == 0 {
                return Ok(cluster);
            }
        }
        Err(VfsError::NoSpace)
    }

    fn allocate(&mut self) -> Result<u32, VfsError> {
        let cluster = self.find_free()?;
        self.invalidate_summary()?;
        let start = self.data_sector(cluster);
        for sector in start..start + self.layout.cluster_sectors {
            self.write_sector(sector, &[0; SECTOR_SIZE])?;
        }
        self.set_fat(cluster, MASK)?;
        self.free_hint = if cluster == self.layout.last_cluster {
            2
        } else {
            cluster + 1
        };
        Ok(cluster)
    }

    fn release(&mut self, chain: &[u32]) -> Result<(), VfsError> {
        if !chain.is_empty() {
            self.invalidate_summary()?;
        }
        for &cluster in chain {
            self.set_fat(cluster, 0)?;
            self.free_hint = self.free_hint.min(cluster);
        }
        Ok(())
    }

    fn grow(&mut self, chain: &mut Vec<u32>, needed: usize) -> Result<(), VfsError> {
        if needed > MAX_CHAIN_CLUSTERS {
            return Err(VfsError::NoSpace);
        }
        chain
            .try_reserve(needed.saturating_sub(chain.len()))
            .map_err(|_| VfsError::NoSpace)?;
        let original = chain.len();
        let result = (|| {
            while chain.len() < needed {
                let fresh = self.allocate()?;
                if let Some(&last) = chain.last() {
                    if let Err(error) = self.set_fat(last, fresh) {
                        let _ = self.set_fat(last, MASK);
                        let _ = self.release(&[fresh]);
                        return Err(error);
                    }
                }
                chain.push(fresh);
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = self.rollback_growth(chain, original);
        }
        result
    }

    fn rollback_growth(&mut self, chain: &[u32], original: usize) -> Result<(), VfsError> {
        if chain.len() > original {
            if original > 0 {
                self.set_fat(chain[original - 1], MASK)?;
            }
            self.release(&chain[original..])?;
        }
        Ok(())
    }

    fn sector_at(&self, chain: &[u32], offset: usize) -> Result<(u32, usize), VfsError> {
        let cluster = *chain
            .get(offset / self.layout.cluster_bytes())
            .ok_or(VfsError::CorruptFilesystem)?;
        let index = (offset / SECTOR_SIZE) % self.layout.cluster_sectors as usize;
        Ok((
            self.data_sector(cluster) + index as u32,
            offset % SECTOR_SIZE,
        ))
    }

    fn write_range(
        &self,
        chain: &[u32],
        mut offset: usize,
        mut data: &[u8],
    ) -> Result<(), VfsError> {
        while !data.is_empty() {
            let (sector, start) = self.sector_at(chain, offset)?;
            let count = data.len().min(SECTOR_SIZE - start);
            let mut block = if count == SECTOR_SIZE {
                [0; SECTOR_SIZE]
            } else {
                self.read_sector(sector)?
            };
            block[start..start + count].copy_from_slice(&data[..count]);
            self.write_sector(sector, &block)?;
            data = &data[count..];
            offset += count;
        }
        Ok(())
    }

    fn zero_range(&self, chain: &[u32], mut start: usize, end: usize) -> Result<(), VfsError> {
        let zero = [0; SECTOR_SIZE];
        while start < end {
            let count = (end - start).min(SECTOR_SIZE - start % SECTOR_SIZE);
            self.write_range(chain, start, &zero[..count])?;
            start += count;
        }
        Ok(())
    }

    fn grow_file(
        &mut self,
        mut record: Record,
        end: usize,
        offset: usize,
        data: &[u8],
    ) -> Result<(), VfsError> {
        let old_len = record.len() as usize;
        let length = u32::try_from(old_len.max(end)).map_err(|_| VfsError::OffsetOverflow)?;
        let mut chain = self.file_chain(&record)?;
        let original = chain.len();
        self.grow(
            &mut chain,
            (length as usize).div_ceil(self.layout.cluster_bytes()),
        )?;
        let result = (|| {
            self.zero_range(&chain, old_len, offset)?;
            self.write_range(&chain, offset, data)?;
            if length as usize != old_len {
                record.set_file(chain.first().copied().unwrap_or(0), length);
                self.write_slot(record.slot, &record.raw)?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = self.rollback_growth(&chain, original);
        }
        result
    }

    fn checked_file(&self, inode: Inode, writable: bool) -> Result<Record, VfsError> {
        if inode == ROOT {
            return Err(VfsError::IsDirectory);
        }
        let record = self.record(inode)?;
        if record.kind() == NodeKind::Directory {
            return Err(VfsError::IsDirectory);
        }
        if writable && record.read_only() {
            return Err(VfsError::ReadOnly);
        }
        Ok(record)
    }
}

impl FileSystem for Fat32 {
    fn name(&self) -> &'static str {
        "fat32"
    }

    fn supports_file_mapping(&self) -> bool {
        true
    }

    fn root_inode(&self) -> Inode {
        ROOT
    }

    fn metadata(&self, inode: Inode) -> Result<Metadata, VfsError> {
        if inode == ROOT {
            return Ok(Metadata {
                inode,
                kind: NodeKind::Directory,
                len: 0,
                permissions: Permissions::root(0o755),
            });
        }
        Ok(self.record(inode)?.metadata())
    }

    fn lookup(&self, parent: Inode, name: &str) -> Result<Inode, VfsError> {
        Ok(self.find(parent, name)?.slot.inode())
    }

    fn read_dir(&self, inode: Inode) -> Result<Vec<DirEntry>, VfsError> {
        let mut entries = Vec::new();
        let mut bytes = 0;
        self.visit_directory(inode, |record| {
            bytes += core::mem::size_of::<DirEntry>() + record.name.capacity();
            if bytes > DIRECTORY_BUFFER_BYTES {
                return Err(VfsError::NoSpace);
            }
            entries.try_reserve(1).map_err(|_| VfsError::NoSpace)?;
            entries.push(DirEntry {
                metadata: record.metadata(),
                name: record.name,
            });
            Ok(false)
        })?;
        Ok(entries)
    }

    fn create(
        &mut self,
        parent: Inode,
        name: &str,
        kind: NodeKind,
        permissions: Permissions,
    ) -> Result<Inode, VfsError> {
        if kind == NodeKind::Symlink {
            return Err(VfsError::Unsupported);
        }
        if permissions.owner != Owner::default() {
            return Err(VfsError::Unsupported);
        }
        self.create_entry(parent, name, kind, permissions.mode)
    }

    fn set_permissions(&mut self, _: Inode, _: Permissions) -> Result<(), VfsError> {
        Err(VfsError::Unsupported)
    }

    fn read(&self, inode: Inode, offset: usize, buffer: &mut [u8]) -> Result<usize, VfsError> {
        let record = self.checked_file(inode, false)?;
        let count = buffer
            .len()
            .min((record.len() as usize).saturating_sub(offset));
        if count == 0 {
            return Ok(0);
        }
        let chain = self.file_chain(&record)?;
        let mut position = 0;
        while position < count {
            let (sector, start) = self.sector_at(&chain, offset + position)?;
            let block = self.read_sector(sector)?;
            let chunk = (count - position).min(SECTOR_SIZE - start);
            buffer[position..position + chunk].copy_from_slice(&block[start..start + chunk]);
            position += chunk;
        }
        Ok(count)
    }

    fn write(&mut self, inode: Inode, offset: usize, data: &[u8]) -> Result<usize, VfsError> {
        let record = self.checked_file(inode, true)?;
        if data.is_empty() {
            return Ok(0);
        }
        let end = offset
            .checked_add(data.len())
            .ok_or(VfsError::OffsetOverflow)?;
        self.grow_file(record, end, offset, data)?;
        Ok(data.len())
    }

    fn truncate(&mut self, inode: Inode, len: usize) -> Result<(), VfsError> {
        let mut record = self.checked_file(inode, true)?;
        let old_len = record.len() as usize;
        if len >= old_len {
            return self.grow_file(record, len, len, &[]);
        }
        let chain = self.file_chain(&record)?;
        let keep = len.div_ceil(self.layout.cluster_bytes());
        record.set_file(if keep == 0 { 0 } else { chain[0] }, len as u32);
        self.write_slot(record.slot, &record.raw)?;
        if keep != 0 && keep < chain.len() {
            self.set_fat(chain[keep - 1], MASK)?;
        }
        self.release(&chain[keep..])
    }

    fn remove(&mut self, parent: Inode, name: &str) -> Result<(), VfsError> {
        self.remove_entry(parent, name)
    }
}

fn le16(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(data[offset..offset + 2].try_into().expect("two-byte field"))
}

fn le32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        data[offset..offset + 4]
            .try_into()
            .expect("four-byte field"),
    )
}

fn block_error(error: BlockError) -> VfsError {
    match error {
        BlockError::OutOfRange => VfsError::CorruptFilesystem,
        BlockError::ReadOnly => VfsError::ReadOnly,
        BlockError::Io => VfsError::Io,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{partition, vfs::Vfs};
    use alloc::{collections::BTreeMap, sync::Arc, vec};
    use std::sync::Mutex;

    const SECTORS: u32 = 68_000;
    const FAT_SECTORS: u32 = 524;
    const DATA_START: u32 = 32 + 2 * FAT_SECTORS;

    #[derive(Clone, Default)]
    struct Image(Arc<Mutex<BTreeMap<u64, [u8; SECTOR_SIZE]>>>);

    impl BlockDevice for Image {
        fn sector_count(&self) -> u64 {
            u64::from(SECTORS)
        }

        fn read_sector(
            &self,
            sector: u64,
            buffer: &mut [u8; SECTOR_SIZE],
        ) -> Result<(), BlockError> {
            if sector >= self.sector_count() {
                return Err(BlockError::OutOfRange);
            }
            *buffer = self
                .0
                .lock()
                .unwrap()
                .get(&sector)
                .copied()
                .unwrap_or([0; SECTOR_SIZE]);
            Ok(())
        }

        fn write_sector(&self, sector: u64, buffer: &[u8; SECTOR_SIZE]) -> Result<(), BlockError> {
            if sector >= self.sector_count() {
                return Err(BlockError::OutOfRange);
            }
            self.0.lock().unwrap().insert(sector, *buffer);
            Ok(())
        }
    }

    fn image() -> Image {
        let image = Image::default();
        let mut boot = [0; SECTOR_SIZE];
        boot[0] = 0xeb;
        boot[11..13].copy_from_slice(&512u16.to_le_bytes());
        boot[13] = 1;
        boot[14..16].copy_from_slice(&32u16.to_le_bytes());
        boot[16] = 2;
        boot[32..36].copy_from_slice(&SECTORS.to_le_bytes());
        boot[36..40].copy_from_slice(&FAT_SECTORS.to_le_bytes());
        boot[44..48].copy_from_slice(&2u32.to_le_bytes());
        boot[510..].copy_from_slice(&[0x55, 0xaa]);
        image.write_sector(0, &boot).unwrap();
        let mut fat = [0; SECTOR_SIZE];
        fat[..12].copy_from_slice(&[
            0xf8, 0xff, 0xff, 0x0f, 0xff, 0xff, 0xff, 0x0f, 0xff, 0xff, 0xff, 0x0f,
        ]);
        for sector in [32, 32 + FAT_SECTORS] {
            image.write_sector(u64::from(sector), &fat).unwrap();
        }
        image
    }

    #[test]
    fn rejects_invalid_geometry_and_cycles_without_disk_writes() {
        let image = image();
        assert_eq!(partition::discover(&image), Ok(None));
        let mut fat = [0; SECTOR_SIZE];
        image.read_sector(32, &mut fat).unwrap();
        fat[8..12].copy_from_slice(&2u32.to_le_bytes());
        image.write_sector(32, &fat).unwrap();
        let before = image.0.lock().unwrap().clone();
        assert!(matches!(
            Fat32::mount(Box::new(image.clone())),
            Err(VfsError::CorruptFilesystem)
        ));
        assert_eq!(*image.0.lock().unwrap(), before);

        let mut boot = [0; SECTOR_SIZE];
        image.read_sector(0, &mut boot).unwrap();
        boot[32..36].copy_from_slice(&(SECTORS + 1).to_le_bytes());
        image.write_sector(0, &boot).unwrap();
        assert!(matches!(
            Fat32::mount(Box::new(image)),
            Err(VfsError::CorruptFilesystem)
        ));
    }

    #[test]
    fn reads_writes_and_reclaims_files_across_directory_and_file_clusters() {
        let image = image();
        let mut vfs = Vfs::new(Box::new(Fat32::mount(Box::new(image.clone())).unwrap()));
        vfs.create_dir("/Save Data").unwrap();
        for number in 0..15 {
            vfs.create_file(&alloc::format!("/Save Data/{number:02}.BIN"))
                .unwrap();
        }
        let path = "/Save Data/météo journal test.txt";
        vfs.create_file(path).unwrap();
        let payload = vec![0x67; 800];
        assert_eq!(vfs.write(path, 700, &payload), Ok(payload.len()));
        let alias = "/SAVEDA~1/M__T__~1.TXT";
        let entries = vfs.read_dir("/Save Data").unwrap();
        assert_eq!(entries.len(), 16);
        assert!(entries
            .iter()
            .any(|entry| entry.name == "météo journal test.txt"));
        assert_eq!(
            vfs.create_file("/save data/MÉTÉO JOURNAL TEST.TXT"),
            Err(VfsError::AlreadyExists)
        );
        assert_eq!(vfs.remove("/Save Data"), Err(VfsError::DirectoryNotEmpty));
        drop(vfs);

        let mut vfs = Vfs::new(Box::new(Fat32::mount(Box::new(image.clone())).unwrap()));
        let data = vfs.read_all("/save data/MÉTÉO JOURNAL TEST.TXT").unwrap();
        assert_eq!(vfs.read_all(alias).unwrap(), data);
        assert_eq!(&data[..700], &[0; 700]);
        assert_eq!(&data[700..], &payload);
        // Truncate and regrow without exposing old data from the cluster tail.
        vfs.truncate(path, 801).unwrap();
        vfs.truncate(path, 1200).unwrap();
        let data = vfs.read_all(path).unwrap();
        assert_eq!(&data[700..801], &[0x67; 101]);
        assert_eq!(&data[801..], &[0; 399]);
        vfs.remove(path).unwrap();
        assert_eq!(vfs.metadata(alias), Err(VfsError::NotFound));
        for number in 0..15 {
            vfs.remove(&alloc::format!("/Save Data/{number:02}.BIN"))
                .unwrap();
        }
        vfs.remove("/Save Data").unwrap();
        assert!(vfs.read_dir("/").unwrap().is_empty());
        let fs = Fat32::mount(Box::new(image.clone())).unwrap();
        assert_eq!(fs.chain(2).unwrap(), [2]);
        assert_eq!(fs.find_free().unwrap(), 3);
        assert_eq!(
            fs.read_sector(32).unwrap(),
            fs.read_sector(32 + FAT_SECTORS).unwrap()
        );
        assert_eq!(fs.data_sector(2), DATA_START);
    }
}
