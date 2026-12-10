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

    let zero = path_call(SYS_OPEN, b"/dev/zero", OPEN_READ);
    assert!(!is_error(zero));
    let mut device_bytes = [0xff; 8];
    assert_eq!(read(SYS_READ, zero, &mut device_bytes), 8);
    assert_eq!(device_bytes, [0; 8]);
    release_fd(zero);

    let version = path_call(SYS_OPEN, b"/sys/kernel/abi_version", OPEN_READ);
    assert!(!is_error(version));
    assert_eq!(read(SYS_READ, version, &mut buffer), 2);
    assert_eq!(&buffer, b"1\n");
    release_fd(version);

    let status = path_call(SYS_OPEN, b"/proc/self/status", OPEN_READ);
    assert!(!is_error(status));
    let mut snapshot = [0; 256];
    let size = read(SYS_READ, status, &mut snapshot);
    assert!(size <= snapshot.len() as u64);
    assert!(snapshot[..size as usize].starts_with(b"Name:\t/bin/uapi-probe"));
    release_fd(status);

    verify_vm();

    assert_eq!(call(SYS_SET_IDS, 1000, 1001, 0), 0);
    assert_eq!(call(SYS_GET_ID, 0, 0, 0), 1000);
    assert_eq!(call(SYS_GET_ID, 1, 0, 0), 1001);
    assert_eq!(call(SYS_SET_IDS, 0, 0, 0), EPERM);
    assert_eq!(path_call(SYS_MKDIR, b"/tmp/restricted", 0), EPERM);
    assert_eq!(call(SYS_POWER, u64::MAX, 0, 0), EPERM);
    print(b"GENERIC UAPI: descriptors and credentials verified\n");
    print(b"GENERIC UAPI: virtual filesystems verified\n");
    exit(0);
}

fn verify_vm() {
    const PAGE: u64 = 4096;
    let base = call(SYS_MMAP, 0, PAGE * 3, PROT_READ | PROT_WRITE);
    assert!(!is_error(base));
    let first = base as *mut u8;
    let second = (base + PAGE) as *mut u8;
    // SAFETY: the native mapping is read-write and spans three pages.
    unsafe {
        assert_eq!(first.read_volatile(), 0);
        first.write_volatile(19);
        second.write_volatile(42);
    }

    assert_eq!(call(SYS_MPROTECT, base + PAGE, PAGE, PROT_NONE), 0);
    assert_eq!(call(SYS_WRITE, 1, base + PAGE, 1), EFAULT);
    assert_eq!(call(SYS_MPROTECT, base + PAGE, PAGE, PROT_READ), 0);
    // SAFETY: the second page is readable again and must retain its data.
    unsafe {
        assert_eq!(second.read_volatile(), 42);
    }
    let zero = path_call(SYS_OPEN, b"/dev/zero", OPEN_READ);
    assert!(!is_error(zero));
    assert_eq!(call(SYS_READ, zero, base + PAGE, 1), EFAULT);
    assert_eq!(call(SYS_READ, zero, base + 2 * PAGE, 1), 1);
    release_fd(zero);

    assert_eq!(call(SYS_MUNMAP, base + PAGE, PAGE, 0), 0);
    assert_eq!(call(SYS_WRITE, 1, base + PAGE, 1), EFAULT);
    assert_eq!(call(SYS_MPROTECT, base, 3 * PAGE, PROT_READ), ENOMEM);
    assert_eq!(call(SYS_MUNMAP, base, 3 * PAGE, 0), 0);

    let heap = call(SYS_BRK, 0, 0, 0);
    assert!(!is_error(heap));
    assert_eq!(call(SYS_BRK, heap + PAGE + 1, 0, 0), heap + PAGE + 1);
    // SAFETY: the second heap page is valid after increasing the break.
    unsafe {
        ((heap + PAGE) as *mut u8).write_volatile(7);
    }
    assert_eq!(call(SYS_BRK, heap + PAGE, 0, 0), heap + PAGE);
    assert_eq!(call(SYS_WRITE, 1, heap + PAGE, 1), EFAULT);
    assert_eq!(call(SYS_BRK, heap, 0, 0), heap);
    print(b"GENERIC UAPI: demand paging and VMA permissions verified\n");
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    print(b"GENERIC UAPI: probe failed\n");
    exit(1);
}
