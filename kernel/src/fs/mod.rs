use alloc::{boxed::Box, format, string::String, sync::Arc, vec::Vec};
use kernel_core::{
    block::BlockDevice,
    genericfs::GenericFs,
    partition::{discover, PartitionDevice},
    vfs::{
        normalize_path, DirEntry, Metadata, MountInfo, NodeKind, OpenNode, RamFs, Vfs, VfsError,
    },
};
use spin::Mutex;

pub mod initramfs;
mod virtual_fs;

static VFS: Mutex<Option<Vfs>> = Mutex::new(None);

pub fn init(block_device: Option<Box<dyn BlockDevice>>, archive: &[u8]) {
    let mut vfs = Vfs::new(Box::new(RamFs::new()));

    for path in [
        "/bin", "/dev", "/etc", "/home", "/mnt", "/proc", "/sys", "/tmp", "/vol",
    ] {
        vfs.create_dir(path)
            .unwrap_or_else(|error| panic!("failed to create {path}: {error}"));
    }

    let initramfs_files =
        self::initramfs::unpack(archive, &mut vfs).expect("failed to unpack Generic initramfs");
    crate::log!(
        "[ok] initramfs {} files loaded into root ramfs\n",
        initramfs_files
    );

    for (name, filesystem) in [
        (
            "/tmp",
            Box::new(RamFs::named("tmpfs")) as Box<dyn kernel_core::vfs::FileSystem>,
        ),
        ("/dev", Box::new(virtual_fs::VirtualFs::Dev)),
        ("/proc", Box::new(virtual_fs::VirtualFs::Proc)),
        (
            "/sys",
            Box::new(virtual_fs::VirtualFs::Sys {
                block_device: block_device.is_some(),
            }),
        ),
    ] {
        vfs.mount(name, filesystem)
            .unwrap_or_else(|error| panic!("failed to mount {name}: {error}"));
    }

    #[cfg(feature = "smoke")]
    verify_ramfs(&mut vfs);

    if let Some(device) = block_device {
        mount_storage(&mut vfs, device);
    } else {
        crate::log!("[warn] no virtio block device; persistent /mnt not mounted\n");
    }

    crate::log!(
        "[ok] VFS root=ramfs, {} mount(s), pathname/create/read/write/remove\n",
        vfs.mounts().len()
    );

    let mut global = VFS.lock();
    assert!(global.is_none(), "VFS initialized twice");
    *global = Some(vfs);
}

fn mount_storage(vfs: &mut Vfs, device: Box<dyn BlockDevice>) {
    match discover(&*device) {
        Ok(None) => {
            if let Err(error) = mount_volume(vfs, "/mnt", device) {
                crate::log!("[warn] storage skipped: {}\n", error);
            }
        }
        Ok(Some(partitions)) => {
            let device: Arc<dyn BlockDevice> = Arc::from(device);
            let mut mounted = false;
            for partition in partitions {
                let Ok(view) = PartitionDevice::new(Arc::clone(&device), partition) else {
                    continue;
                };
                let path = if mounted {
                    format!("/vol/{}", partition.number)
                } else {
                    String::from("/mnt")
                };
                if mount_volume(vfs, &path, Box::new(view)).is_ok() {
                    mounted = true;
                }
            }
            if !mounted {
                crate::log!("[warn] storage skipped: no supported filesystem in partition table\n");
            }
        }
        Err(error) => crate::log!(
            "[warn] storage skipped: invalid partition table ({:?})\n",
            error
        ),
    }
}

fn mount_volume(vfs: &mut Vfs, path: &str, device: Box<dyn BlockDevice>) -> Result<(), VfsError> {
    let sectors = device.sector_count();
    let filesystem = GenericFs::mount(device)?;
    if path != "/mnt" {
        vfs.create_dir(path)?;
    }
    vfs.mount(path, Box::new(filesystem))?;
    crate::log!("[ok] GenericFS mounted at {}: {} sectors\n", path, sectors);

    #[cfg(feature = "smoke")]
    if path == "/mnt" {
        let expected = b"generic-storage-smoke-v1";
        let mut marker = [0; b"generic-storage-smoke-v1".len() + 1];
        if vfs.read("/mnt/.generic-smoke-fixture", 0, &mut marker) == Ok(expected.len())
            && &marker[..expected.len()] == expected
        {
            crate::log!("[ok] GenericFS read the storage fixture\n");
        }
    }
    Ok(())
}

pub fn open(path: &str, create: bool, truncate: bool) -> Result<OpenNode, VfsError> {
    with_vfs(|vfs| {
        let node = match vfs.open_node(path) {
            Err(VfsError::NotFound) if create => {
                vfs.create_file(path)?;
                vfs.open_node(path)?
            }
            result => result?,
        };
        if truncate {
            vfs.truncate(path, 0)?;
        }
        Ok(node)
    })
}

pub fn read_node(node: OpenNode, offset: usize, buffer: &mut [u8]) -> Result<usize, VfsError> {
    with_vfs(|vfs| vfs.read_node(node, offset, buffer))
}

pub fn write_node(
    node: OpenNode,
    offset: usize,
    bytes: &[u8],
    append: bool,
) -> Result<(usize, usize), VfsError> {
    with_vfs(|vfs| {
        let offset = if append {
            usize::try_from(vfs.node_metadata(node)?.len).map_err(|_| VfsError::OffsetOverflow)?
        } else {
            offset
        };
        let count = vfs.write_node(node, offset, bytes)?;
        Ok((count, offset + count))
    })
}

pub fn file_mapping_length(node: OpenNode) -> Result<u64, VfsError> {
    with_vfs(|vfs| vfs.file_mapping_length(node))
}

pub fn node_entries(node: OpenNode) -> Result<Vec<DirEntry>, VfsError> {
    with_vfs(|vfs| vfs.node_entries(node))
}

pub fn canonicalize(cwd: &str, path: &str) -> Result<String, VfsError> {
    normalize_path(cwd, path)
}

pub fn metadata(path: &str) -> Result<Metadata, VfsError> {
    with_vfs(|vfs| vfs.metadata(path))
}

pub fn read_dir(path: &str) -> Result<Vec<DirEntry>, VfsError> {
    with_vfs(|vfs| vfs.read_dir(path))
}

pub fn read_executable(path: &str) -> Result<Vec<u8>, VfsError> {
    const MAX_ELF_BYTES: usize = 256 * 1024;
    with_vfs(|vfs| {
        let metadata = vfs.metadata(path)?;
        if metadata.kind != NodeKind::File {
            return Err(VfsError::IsDirectory);
        }
        let length = usize::try_from(metadata.len).map_err(|_| VfsError::OffsetOverflow)?;
        if length > MAX_ELF_BYTES {
            return Err(VfsError::NoSpace);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| VfsError::NoSpace)?;
        bytes.resize(length, 0);
        if vfs.read(path, 0, &mut bytes)? != length {
            return Err(VfsError::Io);
        }
        Ok(bytes)
    })
}

pub fn read_file(path: &str) -> Result<Vec<u8>, VfsError> {
    with_vfs(|vfs| vfs.read_all(path))
}

pub fn write_file(path: &str, data: &[u8], append: bool) -> Result<usize, VfsError> {
    with_vfs(|vfs| {
        let offset = match vfs.metadata(path) {
            Ok(metadata) => {
                if metadata.kind == NodeKind::Directory {
                    return Err(VfsError::IsDirectory);
                }
                if append {
                    usize::try_from(metadata.len).map_err(|_| VfsError::OffsetOverflow)?
                } else {
                    vfs.truncate(path, 0)?;
                    0
                }
            }
            Err(VfsError::NotFound) => {
                vfs.create_file(path)?;
                0
            }
            Err(error) => return Err(error),
        };

        vfs.write(path, offset, data)
    })
}

pub fn touch(path: &str) -> Result<(), VfsError> {
    with_vfs(|vfs| match vfs.metadata(path) {
        Ok(metadata) if metadata.kind == NodeKind::File => Ok(()),
        Ok(_) => Err(VfsError::IsDirectory),
        Err(VfsError::NotFound) => {
            vfs.create_file(path)?;
            Ok(())
        }
        Err(error) => Err(error),
    })
}

pub fn mkdir(path: &str) -> Result<(), VfsError> {
    with_vfs(|vfs| {
        vfs.create_dir(path)?;
        Ok(())
    })
}

pub fn remove(path: &str) -> Result<(), VfsError> {
    with_vfs(|vfs| {
        let node = vfs.open_node(path)?;
        if crate::process::node_is_open(node) {
            return Err(VfsError::Busy);
        }
        vfs.remove(path)
    })
}

pub fn mounts() -> Vec<MountInfo> {
    let global = VFS.lock();
    global
        .as_ref()
        .expect("VFS used before initialization")
        .mounts()
}

#[cfg(feature = "smoke")]
fn verify_ramfs(vfs: &mut Vfs) {
    vfs.create_dir("/tmp/.vfs-smoke")
        .expect("VFS smoke mkdir failed");
    vfs.create_file("/tmp/.vfs-smoke/probe")
        .expect("VFS smoke create failed");
    vfs.write("/tmp/.vfs-smoke/probe", 0, b"generic-vfs")
        .expect("VFS smoke write failed");
    let data = vfs
        .read_all("/tmp/.vfs-smoke/probe")
        .expect("VFS smoke read failed");
    assert_eq!(data, b"generic-vfs", "VFS smoke readback mismatch");
    assert!(vfs
        .read_dir("/tmp/.vfs-smoke")
        .expect("VFS smoke readdir failed")
        .iter()
        .any(|entry| entry.name == "probe"));
    vfs.remove("/tmp/.vfs-smoke/probe")
        .expect("VFS smoke unlink failed");
    vfs.remove("/tmp/.vfs-smoke")
        .expect("VFS smoke rmdir failed");
}

fn with_vfs<T>(operation: impl FnOnce(&mut Vfs) -> Result<T, VfsError>) -> Result<T, VfsError> {
    let mut global = VFS.lock();
    let vfs = global.as_mut().expect("VFS used before initialization");
    operation(vfs)
}
