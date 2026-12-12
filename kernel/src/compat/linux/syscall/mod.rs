//! Linux x86-64 syscall numbers and negative errno values.
use generic_uapi::*;

fn errno(value: u64) -> u64 {
    let code: i64 = match value {
        ENOENT => 2,
        EMFILE => 24,
        ENOSYS => 38,
        EBADF => 9,
        EFAULT => 14,
        EINVAL => 22,
        EAGAIN => 11,
        ENOMEM => 12,
        EPERM => 1,
        EPIPE => 32,
        EROFS => 30,
        EINTR => 4,
        ENODEV => 19,
        _ => 5,
    };
    (-code) as u64
}

pub enum Action {
    Return(u64),
    ThreadExit(u64),
    Exit(u64),
}

pub fn dispatch(number: u64, args: [u64; 6]) -> Action {
    use crate::process as proc;
    let [fd, buffer, count, flags, _, offset] = args;
    let result = |r: Result<u64, u64>| r.unwrap_or_else(errno);
    Action::Return(match number {
        60 => return Action::ThreadExit(fd & 255),
        231 => return Action::Exit(fd & 255),
        1 => {
            let length = count.min(4096) as usize;
            let Ok(bytes) = crate::mm::copy_from_user(buffer, length, 4096) else {
                return Action::Return((-14i64) as u64);
            };
            crate::process::write_current_fd(fd as u32 as u64, &bytes)
                .map(|n| n as u64)
                .unwrap_or_else(errno)
        }
        0 => result(read(fd as u32 as u64, buffer, count)),
        2 => result(open(fd, buffer)),
        257 => result(open(buffer, count)),
        4 => result(stat(fd, buffer)),
        14 => result(signal_mask(fd, buffer, count, flags)),
        3 => result(proc::close_fd(fd as u32 as u64)),
        9 if flags == 0x22 && offset == 0 => result(proc::with_vm(|vm| vm.mmap(0, buffer, count))),
        9 => errno(EINVAL),
        11 => result(proc::with_vm(|vm| vm.munmap(fd, buffer))),
        12 => result(proc::with_vm(|vm| vm.brk(fd).or_else(|_| vm.brk(0)))),
        102 | 107 => result(proc::get_id(false)),
        104 | 108 => result(proc::get_id(true)),
        105 | 106 => result(proc::current_owner().and_then(|owner| {
            let (uid, gid) = (owner.uid as u64, owner.gid as u64);
            let id = fd as u32 as u64;
            if id == if number == 105 { uid } else { gid } {
                Ok(0)
            } else if number == 105 {
                proc::change_ids(id, gid)
            } else {
                proc::change_ids(uid, id)
            }
        })),
        158 if fd == 0x1002 => result(proc::thread::set_fs_base(buffer)),
        158 if fd == 0x1003 => {
            if crate::mm::copy_to_user(buffer, &proc::thread::fs_base().as_u64().to_le_bytes(), 8)
                .is_ok()
            {
                0
            } else {
                errno(EFAULT)
            }
        }
        158 => errno(EINVAL),
        39 => crate::process::current_pid().unwrap_or((-3i64) as u64),
        186 => crate::process::current_tid().unwrap_or_else(errno),
        _ => (-38i64) as u64,
    })
}

fn read(fd: u64, address: u64, count: u64) -> Result<u64, u64> {
    let mut data = [0; 4096];
    let len = count.min(4096) as usize;
    crate::mm::validate_user_range(address, len, true).map_err(|_| EFAULT)?;
    let n = crate::process::read_fd(fd, &mut data[..len])?;
    crate::mm::copy_to_user(address, &data[..n], 4096).map_err(|_| EFAULT)?;
    Ok(n as u64)
}

fn open(address: u64, flags: u64) -> Result<u64, u64> {
    // Absolute paths ignore dirfd. Support O_LARGEFILE on x86-64.
    if flags & !(3 | 0x8000) != 0 {
        return Err(EINVAL);
    }
    let mode = match flags & 3 {
        0 => OPEN_READ,
        1 => OPEN_WRITE,
        2 => OPEN_READ | OPEN_WRITE,
        _ => return Err(EINVAL),
    };
    with_path(address, |path| crate::process::open_fd(path, mode))
}

fn with_path(address: u64, operation: impl FnOnce(&str) -> Result<u64, u64>) -> Result<u64, u64> {
    let mut path = [0; 1024];
    let mut used = 0;
    while used < path.len() {
        let ptr = address.checked_add(used as u64).ok_or(EFAULT)?;
        let len = (4096 - (ptr as usize % 4096)).min(path.len() - used);
        let chunk = crate::mm::copy_from_user(ptr, len, 1024).map_err(|_| EFAULT)?;
        if let Some(end) = chunk.iter().position(|&b| b == 0) {
            path[used..used + end].copy_from_slice(&chunk[..end]);
            let path = core::str::from_utf8(&path[..used + end]).map_err(|_| EINVAL)?;
            if !path.starts_with('/') {
                return Err(ENOENT);
            }
            return operation(path);
        }
        path[used..used + len].copy_from_slice(&chunk);
        used += len;
    }
    Err(EINVAL)
}

// x86-64 stat. Generic VFS currently exposes no timestamps or allocation counts.
fn stat(address: u64, dest: u64) -> Result<u64, u64> {
    use kernel_core::vfs::NodeKind;
    with_path(address, |path| {
        let owner = crate::process::current_owner()?;
        let meta = crate::fs::metadata_as(path, owner).map_err(crate::process::fs_error)?;
        let mode = u32::from(meta.permissions.mode)
            | match meta.kind {
                NodeKind::File => 0o100000,
                NodeKind::Directory => 0o040000,
            };
        let mut bytes = [0u8; 144];
        bytes[8..16].copy_from_slice(&meta.inode.to_le_bytes());
        bytes[16..24].copy_from_slice(&1u64.to_le_bytes());
        bytes[24..28].copy_from_slice(&mode.to_le_bytes());
        bytes[28..32].copy_from_slice(&meta.permissions.owner.uid.to_le_bytes());
        bytes[32..36].copy_from_slice(&meta.permissions.owner.gid.to_le_bytes());
        bytes[48..56].copy_from_slice(&meta.len.to_le_bytes());
        bytes[56..64].copy_from_slice(&4096u64.to_le_bytes());
        crate::mm::copy_to_user(dest, &bytes, bytes.len()).map_err(|_| EFAULT)?;
        Ok(0)
    })
}

fn signal_mask(how: u64, set: u64, old: u64, size: u64) -> Result<u64, u64> {
    if size != 8 {
        return Err(EINVAL);
    }
    let (operation, mask) = if set == 0 {
        (SIGMASK_BLOCK, 0)
    } else {
        let bytes = crate::mm::copy_from_user(set, 8, 8).map_err(|_| EFAULT)?;
        (how, u64::from_le_bytes(bytes[..].try_into().unwrap()))
    };
    if old != 0 {
        crate::mm::validate_user_range(old, 8, true).map_err(|_| EFAULT)?;
    }
    let previous = crate::process::set_signal_mask(operation, mask)?;
    if old != 0 {
        crate::mm::copy_to_user(old, &previous.to_le_bytes(), 8).map_err(|_| EFAULT)?;
    }
    Ok(0)
}
