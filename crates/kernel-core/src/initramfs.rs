use alloc::string::String;

use crate::vfs::{NodeKind, Vfs, VfsError};

pub const SYSTEM_DIRECTORIES: &[&str] = &[
    "/bin", "/dev", "/etc", "/home", "/mnt", "/proc", "/sys", "/tmp", "/vol",
];

pub fn create_system_directories(vfs: &mut Vfs) -> Result<(), VfsError> {
    for path in SYSTEM_DIRECTORIES {
        vfs.create_dir(path)?;
    }
    Ok(())
}

pub fn boot_options(archive: &[u8]) -> Result<(Option<u32>, &[u8]), VfsError> {
    let Some(header) = archive.strip_prefix(b"GIRR") else {
        return Ok((None, archive));
    };
    let mut payload = header;
    let partition = u32::from_le_bytes(take(&mut payload, 4)?.try_into().expect("four bytes"));
    if !payload.starts_with(b"GIR1") {
        return Err(VfsError::CorruptFilesystem);
    }
    Ok((Some(partition), payload))
}

pub fn unpack(archive: &[u8], vfs: &mut Vfs) -> Result<usize, VfsError> {
    let mut remaining = archive
        .strip_prefix(b"GIR1")
        .ok_or(VfsError::CorruptFilesystem)?;
    // Never redirect subsequent archive writes through an earlier link.
    let mut links = alloc::collections::BTreeSet::new();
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
        if name
            .match_indices('/')
            .any(|(i, _)| links.contains(&name[..i]))
        {
            return Err(VfsError::CorruptFilesystem);
        }
        let mut path = String::from("/");
        path.push_str(name);

        match kind {
            1 | 3 => {
                let data = take(&mut remaining, data_len)?;
                let mode = if kind == 3 || name.starts_with("bin/") {
                    0o755
                } else {
                    0o644
                };
                vfs.create_file_with_mode(&path, mode)?;
                if vfs.write(&path, 0, data)? != data.len() {
                    return Err(VfsError::Io);
                }
                files += 1;
            }
            4 => {
                let target = core::str::from_utf8(take(&mut remaining, data_len)?)
                    .map_err(|_| VfsError::CorruptFilesystem)?;
                vfs.symlink(&path, target, crate::vfs::Owner::default())?;
                links.insert(name);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::{Owner, RamFs};
    use alloc::boxed::Box;

    #[test]
    fn archive_links_cannot_redirect_later_records() {
        let mut vfs = Vfs::new(Box::new(RamFs::new()));
        let archive = b"GIR1\x04\x01\0\x01\0\0\0a/\x01\x03\0\x01\0\0\0a/xb\0";
        assert_eq!(unpack(archive, &mut vfs), Err(VfsError::CorruptFilesystem));
        assert_eq!(vfs.read_link("/a", Owner::default()), Ok("/"));
        assert_eq!(vfs.metadata("/x"), Err(VfsError::NotFound));
    }
}
