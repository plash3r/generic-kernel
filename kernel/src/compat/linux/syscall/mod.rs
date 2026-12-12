//! Linux x86-64 syscall numbers and negative errno values.
use generic_uapi::*;

fn errno(value: u64) -> u64 {
    let code: i64 = match value {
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

pub fn dispatch(number: u64, fd: u64, buffer: u64, count: u64) -> Action {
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
        39 => crate::process::current_pid().unwrap_or((-3i64) as u64),
        186 => crate::process::current_tid().unwrap_or_else(errno),
        _ => (-38i64) as u64,
    })
}
