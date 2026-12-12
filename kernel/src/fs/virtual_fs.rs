use alloc::{format, string::ToString, vec::Vec};
use kernel_core::vfs::{DirEntry, FileSystem, Inode, Metadata, NodeKind, Permissions, VfsError};

use crate::{arch, mm, process};

const ROOT: Inode = 1;
const PID_BASE: Inode = 256;

pub enum VirtualFs {
    Dev,
    Proc,
    Sys { block_device: bool },
}

impl VirtualFs {
    fn lookup_fixed(&self, parent: Inode) -> Option<&'static [(&'static str, Inode)]> {
        match (self, parent) {
            (Self::Dev, ROOT) => Some(&[("null", 2), ("zero", 3), ("console", 4)]),
            (Self::Proc, ROOT) => Some(&[("uptime", 2), ("meminfo", 3), ("version", 4)]),
            (Self::Sys { .. }, ROOT) => Some(&[("kernel", 2), ("devices", 3)]),
            (Self::Sys { .. }, 2) => Some(&[("abi_version", 4), ("arch", 5)]),
            (Self::Sys { block_device: true }, 3) => Some(&[("virtio-blk", 6)]),
            (
                Self::Sys {
                    block_device: false,
                },
                3,
            ) => Some(&[]),
            _ => None,
        }
    }

    fn emit(&self, inode: Inode) -> Option<alloc::string::String> {
        match (self, inode) {
            (Self::Proc, 2) => {
                let ms = arch::timer::millis();
                Some(format!("{}.{:03}\n", ms / 1_000, ms % 1_000))
            }
            (Self::Proc, 4) => {
                Some(concat!("Generic Kernel ", env!("CARGO_PKG_VERSION"), " x86_64\n").to_string())
            }
            (Self::Proc, 3) => {
                let memory = mm::stats();
                Some(format!(
                    "MemTotal: {} kB\nMemFree: {} kB\n",
                    memory.physical_total / 1024,
                    memory.physical_free / 1024,
                ))
            }
            (Self::Proc, value) if value >= PID_BASE && value % 2 == 1 => {
                process::process_status((value - PID_BASE) / 2)
            }
            (Self::Sys { .. }, 4) => Some(format!("{}\n", generic_uapi::ABI_VERSION)),
            (Self::Sys { .. }, 5) => Some("x86_64\n".to_string()),
            (Self::Sys { block_device: true }, 6) => Some("legacy PCI transport\n".to_string()),
            _ => None,
        }
    }

    fn push_entry(
        &self,
        output: &mut Vec<DirEntry>,
        name: &str,
        inode: Inode,
    ) -> Result<(), VfsError> {
        output.push(DirEntry {
            name: name.to_string(),
            metadata: self.metadata(inode)?,
        });
        Ok(())
    }
}

fn pid_inode(pid: u64) -> Result<Inode, VfsError> {
    pid.checked_mul(2)
        .and_then(|value| value.checked_add(PID_BASE))
        .ok_or(VfsError::NotFound)
}

impl FileSystem for VirtualFs {
    fn name(&self) -> &'static str {
        match self {
            Self::Dev => "devfs",
            Self::Proc => "procfs",
            Self::Sys { .. } => "sysfs",
        }
    }

    fn root_inode(&self) -> Inode {
        ROOT
    }

    fn metadata(&self, inode: Inode) -> Result<Metadata, VfsError> {
        let (kind, len) = match (self, inode) {
            (_, ROOT) | (Self::Sys { .. }, 2 | 3) => (NodeKind::Directory, 0),
            (Self::Dev, 2..=4) => (NodeKind::File, 0),
            (Self::Proc, value) if value >= PID_BASE && value % 2 == 0 => {
                process::process_status((value - PID_BASE) / 2).ok_or(VfsError::NotFound)?;
                (NodeKind::Directory, 0)
            }
            _ => (
                NodeKind::File,
                self.emit(inode).ok_or(VfsError::NotFound)?.len() as u64,
            ),
        };
        let mode = match kind {
            NodeKind::Directory => 0o755,
            NodeKind::Symlink => 0o777,
            NodeKind::File if matches!(self, Self::Dev) && inode != 4 => 0o666,
            NodeKind::File if matches!(self, Self::Dev) => 0o644,
            NodeKind::File => 0o444,
        };
        Ok(Metadata {
            inode,
            kind,
            len,
            permissions: Permissions::root(mode),
        })
    }

    fn lookup(&self, parent: Inode, name: &str) -> Result<Inode, VfsError> {
        if let Some(inode) = self.lookup_fixed(parent).and_then(|entries| {
            entries
                .iter()
                .find_map(|&(entry, inode)| (entry == name).then_some(inode))
        }) {
            return Ok(inode);
        }
        let inode = match (self, parent, name) {
            (Self::Proc, ROOT, "self") => {
                pid_inode(process::current_pid().map_err(|_| VfsError::NotFound)?)?
            }
            (Self::Proc, ROOT, name) => {
                pid_inode(name.parse::<u64>().map_err(|_| VfsError::NotFound)?)?
            }
            (Self::Proc, value, "status") if value >= PID_BASE && value % 2 == 0 => value + 1,
            _ => return Err(VfsError::NotFound),
        };
        self.metadata(inode)?;
        Ok(inode)
    }

    fn read_dir(&self, inode: Inode) -> Result<Vec<DirEntry>, VfsError> {
        if self.metadata(inode)?.kind != NodeKind::Directory {
            return Err(VfsError::NotDirectory);
        }
        let mut output = Vec::new();
        if let Some(entries) = self.lookup_fixed(inode) {
            for &(name, inode) in entries {
                self.push_entry(&mut output, name, inode)?;
            }
        }
        if matches!(self, Self::Proc) {
            if inode == ROOT {
                if let Ok(pid) = process::current_pid() {
                    self.push_entry(&mut output, "self", pid_inode(pid)?)?;
                }
                for pid in process::process_ids() {
                    self.push_entry(&mut output, &pid.to_string(), pid_inode(pid)?)?;
                }
            } else {
                self.push_entry(&mut output, "status", inode + 1)?;
            }
        }
        Ok(output)
    }

    fn create(
        &mut self,
        _: Inode,
        _: &str,
        _: NodeKind,
        _: Permissions,
    ) -> Result<Inode, VfsError> {
        Err(VfsError::ReadOnly)
    }

    fn read(&self, inode: Inode, offset: usize, buffer: &mut [u8]) -> Result<usize, VfsError> {
        if buffer.is_empty() {
            return Ok(0);
        }
        match (self, inode) {
            (Self::Dev, 2) => Ok(0),
            (Self::Dev, 3) => {
                buffer.fill(0);
                Ok(buffer.len())
            }
            (Self::Dev, 4) => {
                if let Some(byte) = arch::serial::read_byte() {
                    buffer[0] = byte;
                    Ok(1)
                } else {
                    Ok(0)
                }
            }
            _ => {
                if self.metadata(inode)?.kind == NodeKind::Directory {
                    return Err(VfsError::IsDirectory);
                }
                let bytes = self.emit(inode).ok_or(VfsError::NotFound)?;
                let remaining = bytes.as_bytes().get(offset..).unwrap_or_default();
                let count = buffer.len().min(remaining.len());
                buffer[..count].copy_from_slice(&remaining[..count]);
                Ok(count)
            }
        }
    }

    fn write(&mut self, inode: Inode, _: usize, data: &[u8]) -> Result<usize, VfsError> {
        match (self, inode) {
            (Self::Dev, 2 | 3) => Ok(data.len()),
            (Self::Dev, 4) => {
                arch::serial::write_bytes(data);
                Ok(data.len())
            }
            _ => Err(VfsError::ReadOnly),
        }
    }

    fn truncate(&mut self, _: Inode, _: usize) -> Result<(), VfsError> {
        Err(VfsError::ReadOnly)
    }

    fn remove(&mut self, _: Inode, _: &str) -> Result<(), VfsError> {
        Err(VfsError::ReadOnly)
    }
}
