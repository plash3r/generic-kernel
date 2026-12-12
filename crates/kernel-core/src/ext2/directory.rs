use alloc::{string::String, vec::Vec};

use super::{
    le16, le32, set16, set32, DirEntry, Ext2, Node, NodeKind, Permissions, VfsError,
    DIRECTORY_BUFFER_BYTES, INODE_BYTES, MAX_BLOCK, ROOT,
};

const HEADER_BYTES: usize = 8;
const NAME_BYTES: usize = 255;
const MAX_DIRECTORY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Entry {
    pub number: u32,
    address: u64,
    bytes: usize,
}

impl Ext2 {
    fn visit(
        &self,
        directory: &Node,
        mut visitor: impl FnMut(Entry, &[u8]) -> Result<bool, VfsError>,
    ) -> Result<(), VfsError> {
        if directory.kind()? != NodeKind::Directory {
            return Err(VfsError::NotDirectory);
        }
        let block_size = self.layout.block_size as usize;
        let length = directory.len()?;
        if length == 0 || length % block_size as u64 != 0 || length > MAX_DIRECTORY_BYTES {
            return Err(VfsError::CorruptFilesystem);
        }
        let mut bytes = [0; MAX_BLOCK];
        for logical in 0..length / block_size as u64 {
            let block = self
                .resolve_block(directory, logical)?
                .ok_or(VfsError::CorruptFilesystem)?;
            let address = self.layout.block_offset(block);
            self.read_at(address, &mut bytes[..block_size])?;
            let mut offset = 0;
            while offset < block_size {
                let raw = &bytes[offset..block_size];
                if raw.len() < HEADER_BYTES {
                    return Err(VfsError::CorruptFilesystem);
                }
                let number = le32(raw, 0);
                let length = usize::from(le16(raw, 4));
                if length < HEADER_BYTES || length % 4 != 0 || length > raw.len() {
                    return Err(VfsError::CorruptFilesystem);
                }
                let name_len = if number == 0 {
                    0
                } else if self.layout.filetype {
                    usize::from(raw[6])
                } else {
                    usize::from(le16(raw, 6))
                };
                if name_len > NAME_BYTES
                    || dir_bytes(name_len) > length
                    || number > self.layout.inodes
                    || (number != 0 && name_len == 0)
                {
                    return Err(VfsError::CorruptFilesystem);
                }
                let entry = Entry {
                    number,
                    address: address + offset as u64,
                    bytes: length,
                };
                let name = &raw[HEADER_BYTES..HEADER_BYTES + name_len];
                if visitor(entry, name)? {
                    return Ok(());
                }
                offset += length;
            }
        }
        Ok(())
    }

    pub(super) fn find_entry(&self, parent: &Node, name: &str) -> Result<Entry, VfsError> {
        let mut found = None;
        self.visit(parent, |entry, candidate| {
            if entry.number != 0 && candidate == name.as_bytes() {
                found = Some(entry);
                return Ok(true);
            }
            Ok(false)
        })?;
        found.ok_or(VfsError::NotFound)
    }

    pub(super) fn entries(&self, directory: &Node) -> Result<Vec<DirEntry>, VfsError> {
        let mut entries = Vec::new();
        let mut used = 0;
        self.visit(directory, |entry, name| {
            if entry.number == 0 || name == b"." || name == b".." {
                return Ok(false);
            }
            let Ok(name) = core::str::from_utf8(name) else {
                return Ok(false);
            };
            if validate(name).is_err() {
                return Ok(false);
            }
            let node = match self.inode(entry.number) {
                Ok(node) => node,
                Err(VfsError::Unsupported) => return Ok(false),
                Err(error) => return Err(error),
            };
            used += core::mem::size_of::<DirEntry>() + name.len();
            if used > DIRECTORY_BUFFER_BYTES {
                return Err(VfsError::NoSpace);
            }
            entries.try_reserve(1).map_err(|_| VfsError::NoSpace)?;
            let mut text = String::new();
            text.try_reserve_exact(name.len())
                .map_err(|_| VfsError::NoSpace)?;
            text.push_str(name);
            entries.push(DirEntry {
                name: text,
                metadata: node.metadata()?,
            });
            Ok(false)
        })?;
        Ok(entries)
    }

    fn put_entry(&mut self, slot: Entry, name: &str, kind: NodeKind) -> Result<(), VfsError> {
        let mut raw = [0; HEADER_BYTES + NAME_BYTES];
        set32(&mut raw, 0, slot.number);
        set16(&mut raw, 4, slot.bytes as u16);
        raw[6] = name.len() as u8;
        if self.layout.filetype {
            raw[7] = match kind {
                NodeKind::File => 1,
                NodeKind::Directory => 2,
                NodeKind::Symlink => 7,
            };
        }
        raw[HEADER_BYTES..HEADER_BYTES + name.len()].copy_from_slice(name.as_bytes());
        self.stage_at(slot.address, &raw[..HEADER_BYTES + name.len()])
    }

    fn insert_entry(
        &mut self,
        directory: &mut Node,
        name: &str,
        number: u32,
        kind: NodeKind,
    ) -> Result<(), VfsError> {
        let needed = dir_bytes(name.len());
        let mut available = None;
        self.visit(directory, |entry, previous| {
            let used = if entry.number == 0 {
                0
            } else {
                dir_bytes(previous.len())
            };
            if entry.bytes >= used + needed {
                available = Some((entry, used));
                return Ok(true);
            }
            Ok(false)
        })?;
        let (address, bytes) = if let Some((entry, used)) = available {
            if used != 0 {
                self.stage_at(entry.address + 4, &(used as u16).to_le_bytes())?;
            }
            (entry.address + used as u64, entry.bytes - used)
        } else {
            let block_size = u64::from(self.layout.block_size);
            let len = directory.len()?;
            if len + block_size > MAX_DIRECTORY_BYTES {
                return Err(VfsError::NoSpace);
            }
            let fresh = self.ensure_block(directory, len / block_size)?;
            directory.set_len(len + block_size);
            (self.layout.block_offset(fresh), block_size as usize)
        };
        self.put_entry(
            Entry {
                number,
                address,
                bytes,
            },
            name,
            kind,
        )
    }

    pub(super) fn create_entry(
        &mut self,
        parent: u32,
        name: &str,
        kind: NodeKind,
        permissions: Permissions,
    ) -> Result<u32, VfsError> {
        validate(name)?;
        if permissions.mode & !Permissions::MODE_MASK != 0 {
            return Err(VfsError::InvalidPath);
        }
        let mut directory = self.inode(parent)?;
        directory.check_mutable()?;
        match self.find_entry(&directory, name) {
            Ok(_) => return Err(VfsError::AlreadyExists),
            Err(VfsError::NotFound) => {}
            Err(error) => return Err(error),
        }
        let preferred = (parent - 1) / self.layout.inodes_per_group;
        let is_dir = kind == NodeKind::Directory;
        let number = self.allocate_inode(preferred, is_dir)?;
        let mut node = Node {
            number,
            address: self.inode_address(number, false)?,
            raw: [0; INODE_BYTES],
        };
        node.set_permissions(kind, permissions);
        if self.layout.extents {
            node.init_extents();
        }
        node.set_links(if is_dir { 2 } else { 1 });
        if is_dir {
            let block = self.ensure_block(&mut node, 0)?;
            let address = self.layout.block_offset(block);
            let size = self.layout.block_size as usize;
            let dot = dir_bytes(1);
            self.put_entry(
                Entry {
                    number,
                    address,
                    bytes: dot,
                },
                ".",
                kind,
            )?;
            self.put_entry(
                Entry {
                    number: parent,
                    address: address + dot as u64,
                    bytes: size - dot,
                },
                "..",
                kind,
            )?;
            node.set_len(size as u64);
            directory.set_links(
                directory
                    .links()
                    .checked_add(1)
                    .filter(|&links| links <= 32_000)
                    .ok_or(VfsError::NoSpace)?,
            );
        }
        self.insert_entry(&mut directory, name, number, kind)?;
        self.store(&node)?;
        self.store(&directory)?;
        Ok(number)
    }

    pub(super) fn remove_entry(&mut self, parent: u32, name: &str) -> Result<(), VfsError> {
        validate(name)?;
        let mut directory = self.inode(parent)?;
        directory.check_mutable()?;
        let entry = self.find_entry(&directory, name)?;
        if entry.number == ROOT || entry.number == parent {
            return Err(VfsError::CorruptFilesystem);
        }
        let mut node = self.inode(entry.number)?;
        node.check_mutable()?;
        let is_dir = node.kind()? == NodeKind::Directory;
        if is_dir {
            self.visit(&node, |entry, name| {
                if entry.number != 0 && name != b"." && name != b".." {
                    return Err(VfsError::DirectoryNotEmpty);
                }
                Ok(false)
            })?;
            if self.find_entry(&node, ".")?.number != node.number
                || self.find_entry(&node, "..")?.number != parent
                || node.links() != 2
                || directory.links() < 3
            {
                return Err(VfsError::CorruptFilesystem);
            }
            directory.set_links(directory.links() - 1);
            node.set_links(0);
        } else {
            node.set_links(node.links() - 1);
        }
        self.stage_at(entry.address, &0u32.to_le_bytes())?;
        if node.links() == 0 {
            self.free_after(&mut node, 0)?;
            self.free_inode(node.number, is_dir)?;
            self.stage_at(
                node.address,
                &[0; MAX_BLOCK][..self.layout.inode_size as usize],
            )?;
        } else {
            self.store(&node)?;
        }
        self.store(&directory)
    }
}

fn dir_bytes(name: usize) -> usize {
    (HEADER_BYTES + name).next_multiple_of(4)
}

fn validate(name: &str) -> Result<(), VfsError> {
    if name.len() > NAME_BYTES {
        return Err(VfsError::NameTooLong);
    }
    if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
        return Err(VfsError::InvalidName);
    }
    Ok(())
}
