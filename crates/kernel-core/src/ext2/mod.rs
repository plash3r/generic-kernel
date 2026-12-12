//! Classic ext2, using the native VFS and synchronous sector interface.
mod blocks;
mod directory;
mod extents;
mod journal;
mod layout;

use alloc::{boxed::Box, vec::Vec};

use crate::{
    block::{BlockDevice, BlockError, SECTOR_SIZE},
    vfs::{DirEntry, FileSystem, Inode, Metadata, NodeKind, Owner, Permissions, VfsError},
};

use self::layout::Layout;

const ROOT: u32 = 2;
const SUPER_SECTOR: u64 = 2;
const SUPER_MAGIC: u16 = 0xef53;
const CLEAN: u16 = 1;
const MAX_BLOCK: usize = 4096;
const MAX_STAGED_SECTORS: usize = 512;
const DIRECTORY_BUFFER_BYTES: usize = 256 * 1024;
const INODE_BYTES: usize = 128;
const TYPE_MASK: u16 = 0xf000;
const TYPE_FILE: u16 = 0x8000;
const TYPE_DIRECTORY: u16 = 0x4000;
const EXTENT_FLAG: u32 = 0x80000;
const INDEXED: u32 = 0x1000;
const IMMUTABLE: u32 = 0x10;
const APPEND_ONLY: u32 = 0x20;

pub fn has_signature(device: &dyn BlockDevice) -> bool {
    let mut sector = [0; SECTOR_SIZE];
    device.read_sector(SUPER_SECTOR, &mut sector).is_ok() && le16(&sector, 56) == SUPER_MAGIC
}

struct StagedSector {
    number: u64,
    bytes: [u8; SECTOR_SIZE],
}

pub struct Ext2 {
    device: Box<dyn BlockDevice>,
    layout: Layout,
    writable: bool,
    journal: Option<journal::Journal>,
    staged: Vec<StagedSector>,
}

impl Ext2 {
    pub fn mount(device: Box<dyn BlockDevice>) -> Result<Self, VfsError> {
        let mut sector = [0; SECTOR_SIZE];
        device
            .read_sector(SUPER_SECTOR, &mut sector)
            .map_err(block_error)?;
        let layout = Layout::parse(&sector, device.sector_count())?;
        let mut fs = Self {
            journal: None,
            device,
            layout,
            writable: le16(&sector, 58) == CLEAN,
            staged: Vec::new(),
        };
        if le32(&sector, 92) & layout::HAS_JOURNAL != 0 {
            fs.open_journal(&sector)?;
        }
        fs.validate()?;
        Ok(fs)
    }

    fn validate(&self) -> Result<(), VfsError> {
        let fs = self;
        for index in 0..fs.layout.groups {
            fs.group(index)?;
        }
        let root = fs.inode(ROOT)?;
        if root.kind()? != NodeKind::Directory
            || fs.find_entry(&root, ".")?.number != ROOT
            || fs.find_entry(&root, "..")?.number != ROOT
        {
            return Err(VfsError::CorruptFilesystem);
        }
        Ok(())
    }

    fn sector(&self, number: u64) -> Result<[u8; SECTOR_SIZE], VfsError> {
        if number >= self.layout.sectors() {
            return Err(VfsError::CorruptFilesystem);
        }
        if let Ok(index) = self
            .staged
            .binary_search_by_key(&number, |entry| entry.number)
        {
            return Ok(self.staged[index].bytes);
        }
        let mut bytes = [0; SECTOR_SIZE];
        self.device
            .read_sector(number, &mut bytes)
            .map_err(block_error)?;
        Ok(bytes)
    }

    fn read_at(&self, mut offset: u64, mut target: &mut [u8]) -> Result<(), VfsError> {
        while !target.is_empty() {
            let bytes = self.sector(offset / SECTOR_SIZE as u64)?;
            let start = (offset % SECTOR_SIZE as u64) as usize;
            let count = target.len().min(SECTOR_SIZE - start);
            let (part, rest) = target.split_at_mut(count);
            part.copy_from_slice(&bytes[start..start + count]);
            offset += count as u64;
            target = rest;
        }
        Ok(())
    }

    fn stage_at(&mut self, mut offset: u64, mut source: &[u8]) -> Result<(), VfsError> {
        while !source.is_empty() {
            let number = offset / SECTOR_SIZE as u64;
            if number >= self.layout.sectors() {
                return Err(VfsError::CorruptFilesystem);
            }
            let start = (offset % SECTOR_SIZE as u64) as usize;
            let count = source.len().min(SECTOR_SIZE - start);
            let index = match self
                .staged
                .binary_search_by_key(&number, |entry| entry.number)
            {
                Ok(index) => index,
                Err(index) => {
                    if self.staged.len() == MAX_STAGED_SECTORS {
                        return Err(VfsError::NoSpace);
                    }
                    self.staged.try_reserve(1).map_err(|_| VfsError::NoSpace)?;
                    let bytes = if count == SECTOR_SIZE {
                        [0; SECTOR_SIZE]
                    } else {
                        self.sector(number)?
                    };
                    self.staged.insert(index, StagedSector { number, bytes });
                    index
                }
            };
            self.staged[index].bytes[start..start + count].copy_from_slice(&source[..count]);
            offset += count as u64;
            source = &source[count..];
        }
        Ok(())
    }

    fn edit<T>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> Result<T, VfsError>,
    ) -> Result<T, VfsError> {
        if !self.writable {
            return Err(VfsError::ReadOnly);
        }
        let result = operation(self).and_then(|value| {
            if !self.staged.is_empty() {
                if let Err(error) = self.commit() {
                    self.writable = false;
                    return Err(error);
                }
            }
            Ok(value)
        });
        self.staged = Vec::new();
        result
    }

    fn commit(&mut self) -> Result<(), VfsError> {
        if let Some(journal) = self.journal {
            return self.log_changes(journal);
        }
        // Staging prevents logical errors (e.g. ENOSPC) from partially updating
        // disk metadata. A device failure during commit leaves ext2 marked
        // unclean so its standard checker can repair it before further writes.
        let mut superblock = [0; SECTOR_SIZE];
        self.device
            .read_sector(SUPER_SECTOR, &mut superblock)
            .map_err(block_error)?;
        set16(&mut superblock, 58, 0);
        self.device
            .write_sector(SUPER_SECTOR, &superblock)
            .map_err(block_error)?;
        for sector in &self.staged {
            if sector.number == SUPER_SECTOR {
                superblock = sector.bytes;
                continue;
            }
            self.device
                .write_sector(sector.number, &sector.bytes)
                .map_err(block_error)?;
        }
        set16(&mut superblock, 58, CLEAN);
        self.device
            .write_sector(SUPER_SECTOR, &superblock)
            .map_err(block_error)
    }

    fn inode_address(&self, number: u32, allocated: bool) -> Result<u64, VfsError> {
        if number == 0 || number > self.layout.inodes {
            return Err(VfsError::NotFound);
        }
        let group = self.group((number - 1) / self.layout.inodes_per_group)?;
        let local = (number - 1) % self.layout.inodes_per_group;
        if allocated && !self.bitmap_bit(group.inode_bitmap, local)? {
            return Err(VfsError::NotFound);
        }
        Ok(self.layout.block_offset(group.inode_table)
            + u64::from(local) * u64::from(self.layout.inode_size))
    }

    fn inode(&self, number: u32) -> Result<Node, VfsError> {
        if number < self.layout.first_inode && number != ROOT {
            return Err(VfsError::NotFound);
        }
        self.read_inode(number)
    }

    fn read_inode(&self, number: u32) -> Result<Node, VfsError> {
        let mut node = Node {
            number,
            address: self.inode_address(number, true)?,
            raw: [0; INODE_BYTES],
        };
        self.read_at(node.address, &mut node.raw)?;
        if node.links() == 0 || le32(&node.raw, 20) != 0 {
            return Err(VfsError::NotFound);
        }
        // External EA blocks may contain ACLs that this VFS cannot enforce.
        const SUPPORTED_FLAGS: u32 = INDEXED | IMMUTABLE | APPEND_ONLY | 0x300c8;
        if le32(&node.raw, 104) != 0
            || le32(&node.raw, 112) != 0
            || node.flags() & !(SUPPORTED_FLAGS | EXTENT_FLAG) != 0
            || (node.flags() & EXTENT_FLAG != 0) != self.layout.extents
            || (self.layout.extents && le32(&node.raw, 116) != 0)
            || (node.kind()? == NodeKind::Directory && le32(&node.raw, 108) != 0)
        {
            return Err(VfsError::Unsupported);
        }
        if self.layout.extents {
            self.extents(&node)?;
        }
        Ok(node)
    }

    fn store(&mut self, node: &Node) -> Result<(), VfsError> {
        self.stage_at(node.address, &node.raw)
    }

    fn read_node(&self, node: &Node, offset: usize, target: &mut [u8]) -> Result<usize, VfsError> {
        let block_size = self.layout.block_size as usize;
        let size = (node.len()?.saturating_sub(offset as u64)).min(target.len() as u64) as usize;
        let mut copied = 0;
        while copied < size {
            let position = offset.checked_add(copied).ok_or(VfsError::OffsetOverflow)?;
            let within = position % block_size;
            let count = (size - copied).min(block_size - within);
            let output = &mut target[copied..copied + count];
            if let Some(block) = self.resolve_block(node, (position / block_size) as u64)? {
                self.read_at(self.layout.block_offset(block) + within as u64, output)?;
            } else {
                output.fill(0);
            }
            copied += count;
        }
        Ok(size)
    }

    fn write_node(&mut self, node: &mut Node, offset: usize, data: &[u8]) -> Result<(), VfsError> {
        let end = offset
            .checked_add(data.len())
            .ok_or(VfsError::OffsetOverflow)?;
        self.check_size(end as u64)?;
        self.zero_tail(node, node.len()?, offset as u64)?;
        let block_size = self.layout.block_size as usize;
        let mut written = 0;
        while written < data.len() {
            let position = offset + written;
            let within = position % block_size;
            let count = (data.len() - written).min(block_size - within);
            let block = self.ensure_block(node, (position / block_size) as u64)?;
            self.stage_at(
                self.layout.block_offset(block) + within as u64,
                &data[written..written + count],
            )?;
            written += count;
        }
        if end as u64 > node.len()? {
            node.set_len(end as u64);
        }
        Ok(())
    }

    fn resize(&mut self, node: &mut Node, len: u64) -> Result<(), VfsError> {
        self.check_size(len)?;
        let current = node.len()?;
        let block_size = u64::from(self.layout.block_size);
        if len < current {
            self.free_after(node, len.div_ceil(block_size))?;
            self.zero_tail(node, len, len.saturating_add(block_size))?;
        } else {
            self.zero_tail(node, current, len)?;
        }
        node.set_len(len);
        self.store(node)
    }
}

impl FileSystem for Ext2 {
    fn name(&self) -> &'static str {
        if self.layout.extents {
            "ext4"
        } else {
            "ext2"
        }
    }

    fn supports_file_mapping(&self) -> bool {
        true
    }

    fn root_inode(&self) -> Inode {
        u64::from(ROOT)
    }

    fn metadata(&self, inode: Inode) -> Result<Metadata, VfsError> {
        self.inode(inode_number(inode)?)?.metadata()
    }

    fn lookup(&self, parent: Inode, name: &str) -> Result<Inode, VfsError> {
        let parent = self.inode(inode_number(parent)?)?;
        Ok(u64::from(self.find_entry(&parent, name)?.number))
    }

    fn read_dir(&self, inode: Inode) -> Result<Vec<DirEntry>, VfsError> {
        self.entries(&self.inode(inode_number(inode)?)?)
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
        self.edit(|fs| {
            fs.create_entry(inode_number(parent)?, name, kind, permissions)
                .map(u64::from)
        })
    }

    fn set_permissions(&mut self, inode: Inode, permissions: Permissions) -> Result<(), VfsError> {
        self.edit(|fs| {
            let mut node = fs.inode(inode_number(inode)?)?;
            let kind = node.kind()?;
            node.check_mutable()?;
            node.set_permissions(kind, permissions);
            fs.store(&node)
        })
    }

    fn read(&self, inode: Inode, offset: usize, buffer: &mut [u8]) -> Result<usize, VfsError> {
        let node = self.inode(inode_number(inode)?)?;
        node.check_file()?;
        self.read_node(&node, offset, buffer)
    }

    fn write(&mut self, inode: Inode, offset: usize, data: &[u8]) -> Result<usize, VfsError> {
        self.edit(|fs| {
            let mut node = fs.inode(inode_number(inode)?)?;
            node.check_file()?;
            node.check_mutable()?;
            if !data.is_empty() {
                fs.write_node(&mut node, offset, data)?;
                fs.store(&node)?;
            }
            Ok(data.len())
        })
    }

    fn truncate(&mut self, inode: Inode, len: usize) -> Result<(), VfsError> {
        self.edit(|fs| {
            let mut node = fs.inode(inode_number(inode)?)?;
            node.check_file()?;
            node.check_mutable()?;
            fs.resize(&mut node, len as u64)
        })
    }

    fn remove(&mut self, parent: Inode, name: &str) -> Result<(), VfsError> {
        self.edit(|fs| fs.remove_entry(inode_number(parent)?, name))
    }
}

struct Node {
    number: u32,
    address: u64,
    raw: [u8; INODE_BYTES],
}

impl Node {
    fn kind(&self) -> Result<NodeKind, VfsError> {
        match le16(&self.raw, 0) & TYPE_MASK {
            TYPE_FILE => Ok(NodeKind::File),
            TYPE_DIRECTORY => Ok(NodeKind::Directory),
            _ => Err(VfsError::Unsupported),
        }
    }

    fn check_file(&self) -> Result<(), VfsError> {
        if self.kind()? == NodeKind::File {
            Ok(())
        } else {
            Err(VfsError::IsDirectory)
        }
    }

    fn flags(&self) -> u32 {
        le32(&self.raw, 32)
    }

    fn check_mutable(&self) -> Result<(), VfsError> {
        // Also refuse to change indexed or sticky/set-ID directories until the
        // native VFS can enforce and preserve all of their semantics.
        if self.flags() & (INDEXED | IMMUTABLE | APPEND_ONLY) != 0
            || le16(&self.raw, 0) & 0o7000 != 0
        {
            return Err(VfsError::PermissionDenied);
        }
        Ok(())
    }

    fn len(&self) -> Result<u64, VfsError> {
        let low = u64::from(le32(&self.raw, 4));
        let high = if self.kind()? == NodeKind::File {
            u64::from(le32(&self.raw, 108))
        } else {
            0
        };
        Ok(low | (high << 32))
    }

    fn set_len(&mut self, len: u64) {
        set32(&mut self.raw, 4, len as u32);
        set32(&mut self.raw, 108, (len >> 32) as u32);
    }

    fn links(&self) -> u16 {
        le16(&self.raw, 26)
    }

    fn set_links(&mut self, links: u16) {
        set16(&mut self.raw, 26, links);
    }

    fn pointer(&self, index: usize) -> u32 {
        le32(&self.raw, 40 + index * 4)
    }

    fn set_pointer(&mut self, index: usize, block: u32) {
        set32(&mut self.raw, 40 + index * 4, block);
    }

    fn metadata(&self) -> Result<Metadata, VfsError> {
        Ok(Metadata {
            inode: u64::from(self.number),
            kind: self.kind()?,
            len: self.len()?,
            permissions: Permissions {
                mode: le16(&self.raw, 0) & Permissions::MODE_MASK,
                owner: Owner {
                    uid: u32::from(le16(&self.raw, 2)) | (u32::from(le16(&self.raw, 120)) << 16),
                    gid: u32::from(le16(&self.raw, 24)) | (u32::from(le16(&self.raw, 122)) << 16),
                },
            },
        })
    }

    fn set_permissions(&mut self, kind: NodeKind, permissions: Permissions) {
        let kind = match kind {
            NodeKind::File => TYPE_FILE,
            NodeKind::Directory => TYPE_DIRECTORY,
            NodeKind::Symlink => 0o120000,
        };
        let owner = permissions.owner;
        set16(&mut self.raw, 0, kind | permissions.mode);
        set16(&mut self.raw, 2, owner.uid as u16);
        set16(&mut self.raw, 120, (owner.uid >> 16) as u16);
        set16(&mut self.raw, 24, owner.gid as u16);
        set16(&mut self.raw, 122, (owner.gid >> 16) as u16);
    }
}

fn inode_number(number: Inode) -> Result<u32, VfsError> {
    u32::try_from(number).map_err(|_| VfsError::NotFound)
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

fn set16(data: &mut [u8], offset: usize, value: u16) {
    data[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn set32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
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
    use crate::vfs::Vfs;
    use alloc::{sync::Arc, vec};
    use core::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    const SECTORS: u64 = 130;

    #[derive(Clone)]
    struct Image {
        sectors: Arc<Mutex<Vec<[u8; SECTOR_SIZE]>>>,
        fail_on: Arc<AtomicU64>,
    }

    impl BlockDevice for Image {
        fn sector_count(&self) -> u64 {
            self.sectors.lock().unwrap().len() as u64
        }

        fn read_sector(
            &self,
            sector: u64,
            buffer: &mut [u8; SECTOR_SIZE],
        ) -> Result<(), BlockError> {
            *buffer = *self
                .sectors
                .lock()
                .unwrap()
                .get(sector as usize)
                .ok_or(BlockError::OutOfRange)?;
            Ok(())
        }

        fn write_sector(&self, sector: u64, buffer: &[u8; SECTOR_SIZE]) -> Result<(), BlockError> {
            if sector == self.fail_on.load(Ordering::Relaxed) {
                return Err(BlockError::Io);
            }
            *self
                .sectors
                .lock()
                .unwrap()
                .get_mut(sector as usize)
                .ok_or(BlockError::OutOfRange)? = *buffer;
            Ok(())
        }
    }

    fn image() -> Image {
        let mut sectors = vec![[0; SECTOR_SIZE]; SECTORS as usize];
        let superblock = &mut sectors[2];
        for (offset, value) in [
            (0, 32),
            (4, 65),
            (12, 55),
            (16, 22),
            (20, 1),
            (32, 64),
            (36, 64),
            (40, 32),
            (76, 1),
            (84, 11),
            (96, 2),
            (100, 3),
        ] {
            set32(superblock, offset, value);
        }
        set16(superblock, 56, SUPER_MAGIC);
        set16(superblock, 58, CLEAN);
        set16(superblock, 88, 128);
        let descriptor = &mut sectors[4];
        set32(descriptor, 0, 3);
        set32(descriptor, 4, 4);
        set32(descriptor, 8, 5);
        set16(descriptor, 12, 55);
        set16(descriptor, 14, 22);
        set16(descriptor, 16, 1);
        sectors[6][..2].copy_from_slice(&[0xff, 0x01]);
        sectors[8][..2].copy_from_slice(&[0xff, 0x03]);

        let inode = &mut sectors[10][128..256];
        set16(inode, 0, TYPE_DIRECTORY | 0o755);
        set32(inode, 4, 1024);
        set16(inode, 26, 2);
        set32(inode, 28, 2);
        set32(inode, 40, 9);
        let root = &mut sectors[18];
        set32(root, 0, ROOT);
        set16(root, 4, 12);
        root[6..9].copy_from_slice(&[1, 2, b'.']);
        set32(root, 12, ROOT);
        set16(root, 16, 1012);
        root[18..22].copy_from_slice(&[2, 2, b'.', b'.']);

        Image {
            sectors: Arc::new(Mutex::new(sectors)),
            fail_on: Arc::new(AtomicU64::new(u64::MAX)),
        }
    }

    #[test]
    fn read_write_sparse_and_reclaim_multilevel_blocks() {
        let image = image();
        let fs = Ext2::mount(Box::new(image.clone())).unwrap();
        let mut vfs = Vfs::new(Box::new(fs));
        vfs.create_dir("/home").unwrap();
        let path = "/home/data";
        vfs.create_file(path).unwrap();
        let offset = (12 + 256 + 256 * 256) * 1024 + 19;
        assert_eq!(vfs.write(path, offset, b"triple"), Ok(6));
        let mut buffer = [1; 8];
        assert_eq!(vfs.read(path, offset - 2, &mut buffer), Ok(8));
        assert_eq!(&buffer, b"\0\0triple");
        assert_eq!(vfs.remove("/home"), Err(VfsError::DirectoryNotEmpty));
        drop(vfs);

        let mut vfs = Vfs::new(Box::new(Ext2::mount(Box::new(image.clone())).unwrap()));
        assert_eq!(vfs.read(path, offset, &mut buffer), Ok(6));
        assert_eq!(&buffer[..6], b"triple");
        vfs.truncate(path, 0).unwrap();
        vfs.remove(path).unwrap();
        vfs.remove("/home").unwrap();
        assert!(vfs.read_dir("/").unwrap().is_empty());
        let disk = image.sectors.lock().unwrap();
        assert_eq!(le32(&disk[2], 12), 55);
        assert_eq!(le32(&disk[2], 16), 22);
        assert_eq!(le16(&disk[4], 16), 1);
    }

    #[test]
    fn grows_linear_directories_and_reuses_deleted_records() {
        let image = image();
        let mut vfs = Vfs::new(Box::new(Ext2::mount(Box::new(image.clone())).unwrap()));
        vfs.create_dir("/many").unwrap();
        let suffix = "X".repeat(180);
        for index in 0..15 {
            vfs.create_file(&alloc::format!("/many/{index}-{suffix}"))
                .unwrap();
        }
        let length = vfs.metadata("/many").unwrap().len;
        assert!(length > 1024);
        vfs.remove(&alloc::format!("/many/10-{suffix}")).unwrap();
        let new_path = alloc::format!("/many/99-{suffix}");
        vfs.create_file(&new_path).unwrap();
        assert_eq!(vfs.metadata("/many").unwrap().len, length);
        drop(vfs);

        let mut vfs = Vfs::new(Box::new(Ext2::mount(Box::new(image.clone())).unwrap()));
        assert_eq!(vfs.read_dir("/many").unwrap().len(), 15);
        for index in (0..15).filter(|&index| index != 10) {
            vfs.remove(&alloc::format!("/many/{index}-{suffix}"))
                .unwrap();
        }
        vfs.remove(&new_path).unwrap();
        vfs.remove("/many").unwrap();
        assert_eq!(le32(&image.sectors.lock().unwrap()[2], 12), 55);
    }

    #[test]
    fn full_volume_rolls_back_before_disk_io() {
        let image = image();
        let mut vfs = Vfs::new(Box::new(Ext2::mount(Box::new(image.clone())).unwrap()));
        vfs.create_file("/file").unwrap();
        let before = image.sectors.lock().unwrap().clone();
        assert_eq!(
            vfs.write("/file", 0, &vec![1; 60 * 1024]),
            Err(VfsError::NoSpace)
        );
        assert_eq!(*image.sectors.lock().unwrap(), before);
        assert_eq!(vfs.metadata("/file").unwrap().len, 0);
        assert_eq!(vfs.write("/file", 0, b"still writable"), Ok(14));
    }

    #[test]
    fn interrupted_commit_requires_a_filesystem_check_before_more_writes() {
        let image = image();
        let mut vfs = Vfs::new(Box::new(Ext2::mount(Box::new(image.clone())).unwrap()));
        vfs.create_file("/file").unwrap();
        image.fail_on.store(6, Ordering::Relaxed);
        assert_eq!(vfs.write("/file", 0, b"data"), Err(VfsError::Io));
        assert_eq!(le16(&image.sectors.lock().unwrap()[2], 58), 0);
        image.fail_on.store(u64::MAX, Ordering::Relaxed);
        assert_eq!(vfs.write("/file", 0, b"data"), Err(VfsError::ReadOnly));
        let mut remounted = Vfs::new(Box::new(Ext2::mount(Box::new(image)).unwrap()));
        assert_eq!(
            remounted.write("/file", 0, b"data"),
            Err(VfsError::ReadOnly)
        );
    }

    fn extent_image() -> Image {
        let image = image();
        {
            let mut sectors = image.sectors.lock().unwrap();
            set32(&mut sectors[2], 96, 0x42);
            let root = &mut sectors[10][128..256];
            set32(root, 32, EXTENT_FLAG);
            set16(root, 40, 0xf30a);
            set16(root, 42, 1);
            set16(root, 44, 4);
            set16(root, 56, 1);
            set32(root, 60, 9);
        }
        image
    }

    fn journal_image() -> Image {
        let disk = extent_image();
        {
            let mut sectors = disk.sectors.lock().unwrap();
            sectors.resize(2178, [0; SECTOR_SIZE]);
            for (at, value) in [(4, 1089), (32, 1088), (36, 1088), (92, 4), (224, 8)] {
                set32(&mut sectors[2], at, value);
            }
            sectors[6][8..136].fill(0xff);
            let inode = &mut sectors[11][384..512];
            set16(inode, 0, TYPE_FILE | 0o600);
            set32(inode, 4, 1024 * 1024);
            set16(inode, 26, 1);
            set32(inode, 28, 2048);
            set32(inode, 32, EXTENT_FLAG);
            set16(inode, 40, 0xf30a);
            set16(inode, 42, 1);
            set16(inode, 44, 4);
            set16(inode, 56, 1024);
            set32(inode, 60, 65);
            for (at, value) in [
                (0, 0xc03b3998u32),
                (4, 4),
                (12, 1024),
                (16, 1024),
                (20, 1),
                (24, 17),
                (64, 1),
            ] {
                sectors[130][at..at + 4].copy_from_slice(&value.to_be_bytes());
            }
        }
        disk
    }

    #[test]
    fn journal_replays_interrupted_checkpoint_and_skips_unpublished_log() {
        for (fail, committed) in [(130, false), (18, true)] {
            let disk = journal_image();
            let mount = || Vfs::new(Box::new(Ext2::mount(Box::new(disk.clone())).unwrap()));
            let mut vfs = mount();
            disk.fail_on.store(fail, Ordering::Relaxed);
            assert!(vfs.create_dir("/dir").is_err());
            drop(vfs);
            disk.fail_on.store(u64::MAX, Ordering::Relaxed);
            let mut vfs = mount();
            assert_eq!(vfs.read_dir("/dir").is_ok(), committed);
            if committed {
                vfs.remove("/dir").unwrap();
            }
            let sectors = disk.sectors.lock().unwrap();
            assert_eq!(le32(&sectors[2], 96), 0x42);
            assert_eq!(le32(&sectors[2], 12), 55);
            assert_eq!(&sectors[130][28..32], &[0; 4]);
        }
    }

    #[test]
    fn journal_chain_wraps_and_discards_only_uncommitted_tail() {
        for tail in [0u32, 2, 5] {
            let disk = journal_image();
            let before = {
                let mut sectors = disk.sectors.lock().unwrap();
                set32(&mut sectors[2], 96, 0x46);
                sectors[130][24..28].copy_from_slice(&u32::MAX.to_be_bytes());
                sectors[130][28..32].copy_from_slice(&1023u32.to_be_bytes());
                // Two descriptors before the first commit, then a second
                // transaction. Both the ring and transaction number wrap.
                for (pos, kind, seq) in [
                    (1023, 1, u32::MAX),
                    (2, 1, u32::MAX),
                    (4, 2, u32::MAX),
                    (5, 1, 0),
                    (7, tail, 0),
                ] {
                    if kind == 0 {
                        continue;
                    }
                    let header = &mut sectors[130 + 2 * pos];
                    for (i, word) in [0xc03b3998, kind, seq, 9, 8].into_iter().enumerate() {
                        header[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
                    }
                }
                for pos in [1, 3, 6] {
                    let mut data = sectors[18];
                    data[100] = pos as u8;
                    sectors[130 + 2 * pos] = data;
                }
                sectors.clone()
            };
            let result = Ext2::mount(Box::new(disk.clone()));
            let after = disk.sectors.lock().unwrap();
            if tail == 5 {
                assert!(matches!(result, Err(VfsError::Unsupported)));
                assert_eq!(*after, before);
            } else {
                result.unwrap();
                assert_eq!(after[18][100], if tail == 2 { 6 } else { 3 });
                assert_eq!(&after[130][24..28], &1u32.to_be_bytes());
            }
        }
    }

    #[test]
    fn journal_rejects_self_overwrite_before_checkpoint() {
        let disk = journal_image();
        let mut vfs = Vfs::new(Box::new(Ext2::mount(Box::new(disk.clone())).unwrap()));
        disk.fail_on.store(18, Ordering::Relaxed);
        assert!(vfs.create_file("/file").is_err());
        disk.fail_on.store(u64::MAX, Ordering::Relaxed);
        disk.sectors.lock().unwrap()[132][12..16].copy_from_slice(&65u32.to_be_bytes());
        let before = disk.sectors.lock().unwrap().clone();
        assert!(Ext2::mount(Box::new(disk.clone())).is_err());
        assert_eq!(*disk.sectors.lock().unwrap(), before);
    }

    #[test]
    fn inline_extents_merge_and_roll_back_on_capacity() {
        let disk = extent_image();
        let mut vfs = Vfs::new(Box::new(Ext2::mount(Box::new(disk.clone())).unwrap()));
        vfs.create_file("/file").unwrap();
        for index in [0, 1, 2, 4, 6, 8] {
            vfs.write("/file", 1024 * index, b"x").unwrap();
        }
        let before = disk.sectors.lock().unwrap().clone();
        assert_eq!(vfs.write("/file", 10240, b"y"), Err(VfsError::NoSpace));
        assert_eq!(*disk.sectors.lock().unwrap(), before);
        vfs.truncate("/file", 1025).unwrap();
        vfs.remove("/file").unwrap();
        assert_eq!(le32(&disk.sectors.lock().unwrap()[2], 12), 55);
    }

    #[test]
    fn invalid_extent_headers_are_rejected() {
        for (offset, value) in [
            (40, 0),
            (42, 5),
            (44, 0),
            (46, 1),
            (56, 0),
            (56, 32769),
            (58, 1),
            (60, 65),
        ] {
            let disk = extent_image();
            set16(&mut disk.sectors.lock().unwrap()[10], 128 + offset, value);
            assert!(Ext2::mount(Box::new(disk)).is_err());
        }
    }

    #[test]
    fn mixed_extent_format_and_out_of_bounds_metadata_are_rejected_without_writes() {
        let image = image();
        set32(&mut image.sectors.lock().unwrap()[2], 96, 0x42);
        let before = image.sectors.lock().unwrap().clone();
        assert!(matches!(
            Ext2::mount(Box::new(image.clone())),
            Err(VfsError::Unsupported)
        ));
        assert_eq!(*image.sectors.lock().unwrap(), before);

        set32(&mut image.sectors.lock().unwrap()[2], 96, 2);
        set32(&mut image.sectors.lock().unwrap()[4], 8, 64);
        let before = image.sectors.lock().unwrap().clone();
        assert!(matches!(
            Ext2::mount(Box::new(image.clone())),
            Err(VfsError::CorruptFilesystem)
        ));
        assert_eq!(*image.sectors.lock().unwrap(), before);
    }
}
