use alloc::string::String;
use kernel_core::vfs::{NodeKind, Vfs, VfsError};

pub fn boot_archive(info: &bootloader_api::BootInfo) -> Option<&'static [u8]> {
    let address = info.ramdisk_addr.into_option()?;
    let len = usize::try_from(info.ramdisk_len).ok()?;
    if address == 0 || len == 0 || len > isize::MAX as usize {
        return None;
    }
    address.checked_add(len as u64)?;
    // SAFETY: the bootloader gives the virtual address of its ramdisk mapping.
    // The PMM excludes bootloader-owned frames and the kernel never mutates them.
    Some(unsafe { core::slice::from_raw_parts(address as *const u8, len) })
}

pub fn unpack(archive: &[u8], vfs: &mut Vfs) -> Result<usize, VfsError> {
    let mut remaining = archive
        .strip_prefix(b"GIR1")
        .ok_or(VfsError::CorruptFilesystem)?;
    let mut files = 0;
    loop {
        let kind = take(&mut remaining, 1)?[0];
        if kind == 0 {
            if remaining.is_empty() {
                return Ok(files);
            }
            return Err(VfsError::CorruptFilesystem);
        }
        let path_len =
            u16::from_le_bytes(take(&mut remaining, 2)?.try_into().expect("two bytes")) as usize;
        let data_len =
            u32::from_le_bytes(take(&mut remaining, 4)?.try_into().expect("four bytes")) as usize;
        let name = core::str::from_utf8(take(&mut remaining, path_len)?)
            .map_err(|_| VfsError::CorruptFilesystem)?;
        if name.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return Err(VfsError::CorruptFilesystem);
        }
        let mut path = String::from("/");
        path.push_str(name);

        match kind {
            1 => {
                let data = take(&mut remaining, data_len)?;
                vfs.create_file(&path)?;
                vfs.write(&path, 0, data)?;
                files += 1;
            }
            2 if data_len == 0 => match vfs.metadata(&path) {
                Ok(metadata) if metadata.kind == NodeKind::Directory => {}
                Ok(_) => return Err(VfsError::AlreadyExists),
                Err(VfsError::NotFound) => {
                    vfs.create_dir(&path)?;
                }
                Err(error) => return Err(error),
            },
            _ => return Err(VfsError::CorruptFilesystem),
        }
    }
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8], VfsError> {
    let (value, rest) = input
        .split_at_checked(len)
        .ok_or(VfsError::CorruptFilesystem)?;
    *input = rest;
    Ok(value)
}
