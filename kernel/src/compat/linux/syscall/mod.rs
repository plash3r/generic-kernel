//! Linux x86-64 syscall numbers and negative errno values.
use generic_uapi::*;

pub(crate) fn errno(value: u64) -> u64 {
    let code: i64 = match value {
        ECHILD => 10,
        ELOOP => 40,
        EEXIST => 17,
        ENAMETOOLONG => 36,
        E2BIG => 7,
        EBUSY => 16,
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
    Fork,
    Exec,
    Wait,
    Return(u64),
    ThreadExit(u64),
    Exit(u64),
}

pub fn dispatch(number: u64, args: [u64; 6]) -> Action {
    use crate::process as proc;
    let [fd, buffer, count, flags, map_fd, offset] = args;
    let result = |r: Result<u64, u64>| r.unwrap_or_else(errno);
    let value = match number {
        20 => result(writev(fd as u32 as u64, buffer, count)),
        22 => result(pipe(fd)),
        293 if buffer == 0 => result(pipe(fd)),
        32 => result(proc::dup_fd(fd as u32 as u64)),
        33 => result(proc::dup_to(fd as u32 as u64, buffer as u32 as u64)),
        57 => return Action::Fork,
        59 => match exec(fd, buffer, count) {
            Ok(()) => return Action::Exec,
            Err(e) => errno(e),
        },
        61 => match wait(fd as i32, buffer, count, flags) {
            Ok(Some(pid)) => pid,
            Ok(None) => return Action::Wait,
            Err(e) => errno(e),
        },
        63 => result(uname(fd)),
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
        4 | 6 => result(stat(fd, buffer, number == 6)),
        89 => result(readlink(fd, buffer, count)),
        267 => result(readlink(buffer, count, flags)),
        88 => result(symlink(fd, buffer)),
        266 => result(symlink(fd, count)),
        5 => result(proc::fd_metadata(fd as u32 as u64).and_then(|meta| write_stat(meta, buffer))),
        72 if buffer == 1 => result(proc::fd_cloexec(fd as u32 as u64, None)),
        72 if buffer == 2 => result(proc::fd_cloexec(fd as u32 as u64, Some(count & 1 != 0))),
        14 => result(signal_mask(fd, buffer, count, flags)),
        3 => result(proc::close_fd(fd as u32 as u64)),
        // MAP_PRIVATE, optionally MAP_FIXED and/or MAP_ANONYMOUS.
        9 if matches!(flags, 0x22 | 0x32) && offset == 0 => result(proc::with_vm(|vm| {
            vm.mmap_private(fd, buffer, count, flags == 0x32, None)
        })),
        9 if matches!(flags, 2 | 0x12) => result(proc::map_private_file(
            map_fd as u32 as u64,
            fd,
            buffer,
            count,
            offset,
            flags == 0x12,
        )),
        9 => errno(EINVAL),
        10 => result(proc::with_vm(|vm| vm.linux_mprotect(fd, buffer, count))),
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
    };
    if value == errno(EAGAIN) && wait_key(number, fd).is_some() {
        Action::Wait
    } else {
        Action::Return(value)
    }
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
    if flags & !(3 | 0x8000 | 0x80000) != 0 {
        return Err(EINVAL);
    }
    let mode = match flags & 3 {
        0 => OPEN_READ,
        1 => OPEN_WRITE,
        2 => OPEN_READ | OPEN_WRITE,
        _ => return Err(EINVAL),
    };
    with_path(address, |path| {
        let fd = crate::process::open_fd(path, mode)?;
        if flags & 0x80000 != 0 {
            crate::process::fd_cloexec(fd, Some(true))?;
        }
        Ok(fd)
    })
}

fn with_path(address: u64, operation: impl FnOnce(&str) -> Result<u64, u64>) -> Result<u64, u64> {
    with_string(address, |path| {
        if !path.starts_with('/') {
            return Err(ENOENT);
        }
        operation(path)
    })
}

fn symlink(target: u64, link: u64) -> Result<u64, u64> {
    with_string(target, |target| {
        with_path(link, |path| {
            crate::fs::symlink(path, target, crate::process::current_owner()?)
                .map_err(crate::process::fs_error)?;
            Ok(0)
        })
    })
}

fn readlink(path: u64, dest: u64, size: u64) -> Result<u64, u64> {
    if size as i32 <= 0 {
        return Err(EINVAL);
    }
    with_path(path, |path| {
        let target = crate::fs::read_link(path, crate::process::current_owner()?)
            .map_err(crate::process::fs_error)?;
        let len = target.len().min(size as u32 as usize);
        crate::mm::copy_to_user(dest, &target.as_bytes()[..len], kernel_core::vfs::PATH_MAX)
            .map_err(|_| EFAULT)?;
        Ok(len as u64)
    })
}

fn with_string(address: u64, operation: impl FnOnce(&str) -> Result<u64, u64>) -> Result<u64, u64> {
    let mut path = [0; 1024];
    let mut used = 0;
    while used < path.len() {
        let ptr = address.checked_add(used as u64).ok_or(EFAULT)?;
        let len = (4096 - (ptr as usize % 4096)).min(path.len() - used);
        let chunk = crate::mm::copy_from_user(ptr, len, 1024).map_err(|_| EFAULT)?;
        if let Some(end) = chunk.iter().position(|&b| b == 0) {
            path[used..used + end].copy_from_slice(&chunk[..end]);
            let path = core::str::from_utf8(&path[..used + end]).map_err(|_| EINVAL)?;
            return operation(path);
        }
        path[used..used + len].copy_from_slice(&chunk);
        used += len;
    }
    Err(ENAMETOOLONG)
}

// x86-64 stat. Generic VFS currently exposes no timestamps or allocation counts.
fn stat(address: u64, dest: u64, nofollow: bool) -> Result<u64, u64> {
    with_path(address, |path| {
        let owner = crate::process::current_owner()?;
        let meta = if nofollow {
            crate::fs::link_metadata_as(path, owner)
        } else {
            crate::fs::metadata_as(path, owner)
        }
        .map_err(crate::process::fs_error)?;
        write_stat(meta, dest)
    })
}

fn write_stat(meta: kernel_core::vfs::Metadata, dest: u64) -> Result<u64, u64> {
    use kernel_core::vfs::NodeKind;
    let mode = u32::from(meta.permissions.mode)
        | match meta.kind {
            NodeKind::File => 0o100000,
            NodeKind::Directory => 0o040000,
            NodeKind::Symlink => 0o120000,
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

pub(crate) fn wait_key(number: u64, fd: u64) -> Option<crate::sched::WaitKey> {
    let op = match number {
        0 => SYS_READ,
        1 | 20 => SYS_WRITE,
        61 => SYS_WAIT,
        _ => return None,
    };
    crate::process::syscall_wait_key(op, fd as u32 as u64, WAIT_BLOCKING)
}

fn pipe(dest: u64) -> Result<u64, u64> {
    crate::mm::validate_user_range(dest, 8, true).map_err(|_| EFAULT)?;
    let [r, w] = crate::process::pipe(PIPE_BLOCKING)?;
    let pair = r | (w << 32);
    if crate::mm::copy_to_user(dest, &pair.to_le_bytes(), 8).is_err() {
        let _ = crate::process::close_fd(r);
        let _ = crate::process::close_fd(w);
        return Err(EFAULT);
    }
    Ok(0)
}

fn wait(pid: i32, status: u64, options: u64, usage: u64) -> Result<Option<u64>, u64> {
    use crate::{arch::user::Exit, process};
    if pid == 0 || pid < -1 || options & !1 != 0 || usage != 0 {
        return Err(EINVAL);
    }
    let parent = process::current_pid().map_err(|_| ECHILD)?;
    let target = if pid == -1 { 0 } else { pid as u64 };
    let Some((child, exit)) = process::wait_child(parent, target).map_err(|_| ECHILD)? else {
        return Ok((options == 1).then_some(0));
    };
    let code = match exit {
        Exit::Status(v) => ((v & 255) as u32) << 8,
        Exit::Signal(v) => v as u32,
        Exit::Fault(v) => v as u32,
    };
    if status != 0 {
        crate::mm::copy_to_user(status, &code.to_le_bytes(), 4).map_err(|_| EFAULT)?;
    }
    process::reap(parent, child);
    Ok(Some(child))
}

// Copy pointers and strings before queueing replacement of the current CR3.
// Limit each vector to 64 entries and both vectors to one startup page.
fn strings(array: u64, budget: &mut usize) -> Result<alloc::vec::Vec<u8>, u64> {
    use crate::mm::copy_from_user;
    let mut out = alloc::vec::Vec::new();
    if array == 0 {
        return Ok(out);
    }
    for index in 0..=64 {
        let bytes = copy_from_user(array.checked_add(index * 8).ok_or(EFAULT)?, 8, 8)
            .map_err(|_| EFAULT)?;
        let mut ptr = u64::from_le_bytes(bytes[..].try_into().unwrap());
        if ptr == 0 {
            return Ok(out);
        }
        if index == 64 {
            return Err(E2BIG);
        }
        *budget = budget.checked_sub(8).ok_or(E2BIG)?;
        loop {
            let count = (*budget).min(4096 - ptr as usize % 4096).min(256);
            if count == 0 {
                return Err(E2BIG);
            }
            let chunk = copy_from_user(ptr, count, 256).map_err(|_| EFAULT)?;
            let end = chunk.iter().position(|&b| b == 0);
            let len = end.map_or(count, |n| n + 1);
            out.try_reserve(len).map_err(|_| ENOMEM)?;
            out.extend_from_slice(&chunk[..len]);
            *budget -= len;
            if end.is_some() {
                break;
            }
            ptr = ptr.checked_add(len as u64).ok_or(EFAULT)?;
        }
    }
    Err(E2BIG)
}

fn exec(address: u64, args: u64, environment: u64) -> Result<(), u64> {
    with_path(address, |path| {
        let mut budget = 4096 - 256 - path.len();
        let mut argv = strings(args, &mut budget)?;
        argv.pop();
        let env = strings(environment, &mut budget)?;
        crate::process::queue_image(path.into(), Some((&argv, &env)))?;
        Ok(0)
    })
    .map(|_| ())
}

// Linux x86-64 new_utsname contains six NUL-padded fields.
fn uname(destination: u64) -> Result<u64, u64> {
    let mut bytes = [0u8; 65 * 6];
    let fields = [
        "Generic",
        "generic",
        env!("CARGO_PKG_VERSION"),
        "Generic Kernel",
        "x86_64",
        "",
    ];
    for (field, value) in bytes.chunks_exact_mut(65).zip(fields) {
        let size = value.len().min(64);
        field[..size].copy_from_slice(&value.as_bytes()[..size]);
    }
    crate::mm::copy_to_user(destination, &bytes, bytes.len()).map_err(|_| EFAULT)?;
    Ok(0)
}

// Gather up to one pipe buffer so a short write can be retried atomically.
fn writev(fd: u64, address: u64, count: u64) -> Result<u64, u64> {
    if count > 1024 {
        return Err(EINVAL);
    }
    let mut buffer = [0; 4096];
    let mut used = 0;
    for index in 0..count {
        let ptr = address.checked_add(index * 16).ok_or(EFAULT)?;
        let vector = crate::mm::copy_from_user(ptr, 16, 16).map_err(|_| EFAULT)?;
        let source = u64::from_le_bytes(vector[..8].try_into().unwrap());
        let length = u64::from_le_bytes(vector[8..].try_into().unwrap());
        if length > isize::MAX as u64 {
            return Err(EINVAL);
        }
        let n = (length as usize).min(buffer.len() - used);
        let chunk = crate::mm::copy_from_user(source, n, 4096).map_err(|_| EFAULT)?;
        buffer[used..used + n].copy_from_slice(&chunk);
        used += n;
        if used == buffer.len() {
            break;
        }
    }
    crate::process::write_current_fd(fd, &buffer[..used]).map(|n| n as u64)
}
