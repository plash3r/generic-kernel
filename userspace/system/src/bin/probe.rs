#![no_std]
#![no_main]

use generic_system::*;

core::arch::global_asm!(".global _start", "_start:", "call generic_main", "ud2",);

#[no_mangle]
extern "C" fn generic_main() -> ! {
    let path = b"/tmp/uapi-probe";
    let fd = path_call(SYS_OPEN, path, OPEN_CREATE | OPEN_READ | OPEN_WRITE);
    assert!(!is_error(fd));
    assert_eq!(write(fd, b"abcd"), 4);
    let duplicate = call(SYS_DUP, fd, 0, 0);
    assert!(!is_error(duplicate));
    assert_eq!(call(SYS_SEEK, duplicate, 0, 0), 0);
    let mut buffer = [0; 2];
    assert_eq!(read(SYS_READ, fd, &mut buffer), 2);
    assert_eq!(&buffer, b"ab");
    assert_eq!(read(SYS_READ, duplicate, &mut buffer), 2);
    assert_eq!(&buffer, b"cd");
    assert_eq!(path_call(SYS_REMOVE, path, 0), EBUSY);
    release_fd(fd);
    release_fd(duplicate);
    assert_eq!(path_call(SYS_REMOVE, path, 0), 0);

    assert_eq!(call(SYS_SET_IDS, 1000, 1001, 0), 0);
    assert_eq!(call(SYS_GET_ID, 0, 0, 0), 1000);
    assert_eq!(call(SYS_GET_ID, 1, 0, 0), 1001);
    assert_eq!(call(SYS_SET_IDS, 0, 0, 0), EPERM);
    assert_eq!(path_call(SYS_MKDIR, b"/tmp/restricted", 0), EPERM);
    assert_eq!(call(SYS_POWER, u64::MAX, 0, 0), EPERM);
    print(b"GENERIC UAPI: descriptors and credentials verified\n");
    exit(0);
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    print(b"GENERIC UAPI: probe failed\n");
    exit(1);
}
