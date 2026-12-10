#![no_std]

use core::arch::asm;
pub use generic_uapi::*;

pub fn call(number: u64, arg0: u64, arg1: u64, arg2: u64) -> u64 {
    let mut result = number;
    // SAFETY: Generic preserves all user general registers except RAX and validates user pointers.
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") result,
            in("rdi") arg0,
            in("rsi") arg1,
            in("rdx") arg2,
            options(nostack)
        );
    }
    result
}

pub fn path_call(number: u64, path: &[u8], flags: u64) -> u64 {
    call(number, path.as_ptr() as u64, path.len() as u64, flags)
}

pub fn read(number: u64, fd: u64, bytes: &mut [u8]) -> u64 {
    call(number, fd, bytes.as_mut_ptr() as u64, bytes.len() as u64)
}

pub fn write(fd: u64, bytes: &[u8]) -> u64 {
    call(SYS_WRITE, fd, bytes.as_ptr() as u64, bytes.len() as u64)
}

pub fn print(bytes: &[u8]) {
    write(1, bytes);
}

pub fn pause() {
    call(SYS_PAUSE, 0, 0, 0);
}

pub fn release_fd(fd: u64) {
    call(SYS_CLOSE, fd, 0, 0);
}

pub fn is_error(value: u64) -> bool {
    (value as i64) < 0
}

pub fn exit(status: u64) -> ! {
    call(SYS_EXIT, status, 0, 0);
    loop {
        pause();
    }
}
