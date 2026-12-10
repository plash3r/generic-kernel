#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};
use generic_system::*;

core::arch::global_asm!(".global _start", "_start:", "call generic_main", "ud2",);

core::arch::global_asm!(
    ".global probe_sigreturn",
    "probe_sigreturn:",
    "mov rax, {sigreturn}",
    "int 0x80",
    "ud2",
    sigreturn = const SYS_SIGRETURN,
);

unsafe extern "C" {
    fn probe_sigreturn();
}

static SIGNAL_COUNT: AtomicU64 = AtomicU64::new(0);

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
    verify_fork();
    verify_backed_vm();

    verify_ipc();
    verify_signals();
    verify_blocking_pipes();
    verify_storage();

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

fn verify_fork() {
    const PAGE: u64 = 4096;
    let base = call(SYS_MMAP, 0, 3 * PAGE, PROT_READ | PROT_WRITE);
    assert!(!is_error(base));
    let first = base as *mut u8;
    let second = (base + PAGE) as *mut u8;
    let third = (base + 2 * PAGE) as *mut u8;
    // SAFETY: all three addresses are within the writable anonymous mapping.
    unsafe {
        first.write_volatile(19);
        second.write_volatile(23);
        third.write_volatile(29);
    }
    assert_eq!(call(SYS_MPROTECT, base + 2 * PAGE, PAGE, PROT_NONE), 0);

    let mut pipe = [0u64; 2];
    assert_eq!(call(SYS_PIPE, pipe.as_mut_ptr() as u64, 0, 0), 0);
    let [reader, writer] = pipe;
    let child = call(SYS_FORK, 0, 0, 0);
    assert!(!is_error(child));
    if child == 0 {
        release_fd(reader);
        // SAFETY: these two pages are readable at the same virtual addresses after fork.
        unsafe {
            assert_eq!(first.read_volatile(), 19);
            assert_eq!(second.read_volatile(), 23);
            first.write_volatile(47);
        }
        let zero = path_call(SYS_OPEN, b"/dev/zero", OPEN_READ);
        assert!(!is_error(zero));
        assert_eq!(call(SYS_READ, zero, base + PAGE, 1), 1);
        release_fd(zero);
        assert_eq!(call(SYS_WRITE, writer, base + 2 * PAGE, 1), EFAULT);
        assert_eq!(
            call(SYS_MPROTECT, base + 2 * PAGE, PAGE, PROT_READ | PROT_WRITE),
            0
        );
        // SAFETY: the child changed its copy of the third page back to read-write.
        unsafe {
            assert_eq!(second.read_volatile(), 0);
            assert_eq!(third.read_volatile(), 29);
            third.write_volatile(53);
        }
        assert_eq!(call(SYS_MUNMAP, base, 3 * PAGE, 0), 0);
        assert_eq!(write(writer, b"child"), 5);
        exit(0);
    }

    release_fd(writer);
    // SAFETY: the parent's first page is still writable, through copy-on-write.
    unsafe { first.write_volatile(31) };
    assert_eq!(wait_status(child), 0);
    let mut message = [0; 5];
    assert_eq!(read(SYS_READ, reader, &mut message), 5);
    assert_eq!(&message, b"child");
    release_fd(reader);
    assert_eq!(call(SYS_MPROTECT, base + 2 * PAGE, PAGE, PROT_READ), 0);
    // SAFETY: all three pages are readable in the parent and outlive the child's unmap.
    unsafe {
        assert_eq!(first.read_volatile(), 31);
        assert_eq!(second.read_volatile(), 23);
        assert_eq!(third.read_volatile(), 29);
        second.write_volatile(37);
    }
    assert_eq!(call(SYS_MUNMAP, base, 3 * PAGE, 0), 0);
    print(b"GENERIC UAPI: fork and copy-on-write verified\n");
}

fn verify_backed_vm() {
    const PAGE: u64 = 4096;
    let path = b"/tmp/mmap-probe";
    let fd = path_call(SYS_OPEN, path, OPEN_CREATE | OPEN_READ | OPEN_WRITE);
    assert!(!is_error(fd));
    assert_eq!(write(fd, b"A"), 1);
    assert_eq!(call(SYS_SEEK, fd, 2 * PAGE, 0), 2 * PAGE);
    assert_eq!(write(fd, b"Z"), 1);
    let file = call(SYS_MMAP_FILE, fd, 2 * PAGE + 1, PROT_READ | PROT_WRITE);
    assert!(!is_error(file));
    release_fd(fd);
    assert_eq!(path_call(SYS_REMOVE, path, 0), EBUSY);
    // SAFETY: the mapping covers two full pages and a file byte on the third page.
    unsafe {
        let first = file as *mut u8;
        assert_eq!(first.read_volatile(), b'A');
        first.write_volatile(b'B');
    }
    assert_eq!(call(SYS_MUNMAP, file, 2 * PAGE, 0), 0);
    // SAFETY: the last page is still mapped after removing the prefix.
    unsafe {
        let third = (file + 2 * PAGE) as *const u8;
        assert_eq!(third.read_volatile(), b'Z');
        assert_eq!(third.add(1).read_volatile(), 0);
    }
    assert_eq!(path_call(SYS_REMOVE, path, 0), EBUSY);
    assert_eq!(call(SYS_MUNMAP, file + 2 * PAGE, PAGE, 0), 0);
    let fd = path_call(SYS_OPEN, path, OPEN_READ);
    assert!(!is_error(fd));
    let mut buffer = [0];
    assert_eq!(read(SYS_READ, fd, &mut buffer), 1);
    assert_eq!(&buffer, b"A");
    release_fd(fd);
    assert_eq!(path_call(SYS_REMOVE, path, 0), 0);

    let zero = path_call(SYS_OPEN, b"/dev/zero", OPEN_READ);
    assert!(!is_error(zero));
    assert_eq!(call(SYS_MMAP_FILE, zero, 1, PROT_READ), EINVAL);
    release_fd(zero);

    let object = call(SYS_SHM_CREATE, 2 * PAGE, 0, 0);
    assert!(!is_error(object));
    assert_eq!(
        call(SYS_MMAP_SHARED, object, 0, PROT_READ | PROT_EXEC),
        EINVAL
    );
    let first = call(SYS_MMAP_SHARED, object, 0, PROT_READ | PROT_WRITE);
    let alias = call(SYS_MMAP_SHARED, object, 0, PROT_READ | PROT_WRITE);
    assert!(!is_error(first) && !is_error(alias));
    assert_ne!(first, alias);
    assert_eq!(
        call(SYS_MPROTECT, alias, PAGE, PROT_READ | PROT_EXEC),
        EINVAL
    );
    release_fd(object);

    // SAFETY: both user mappings refer to the first read-write page of the object.
    unsafe {
        (first as *mut u8).write_volatile(17);
        assert_eq!((alias as *const u8).read_volatile(), 17);
    }
    let child = call(SYS_FORK, 0, 0, 0);
    assert!(!is_error(child));
    if child == 0 {
        // SAFETY: fork preserves the shared aliases, including pages that have not faulted yet.
        unsafe {
            (first as *mut u8).write_volatile(27);
            ((alias + PAGE) as *mut u8).write_volatile(43);
        }
        exit(0);
    }
    assert_eq!(wait_status(child), 0);
    assert_eq!(call(SYS_MPROTECT, first, 2 * PAGE, PROT_READ), 0);
    assert_eq!(call(SYS_MUNMAP, alias, 2 * PAGE, 0), 0);
    // SAFETY: the first mapping remains readable after closing the FD and the alias.
    unsafe {
        assert_eq!((first as *const u8).read_volatile(), 27);
        assert_eq!(((first + PAGE) as *const u8).read_volatile(), 43);
    }
    assert_eq!(call(SYS_MUNMAP, first, 2 * PAGE, 0), 0);
    print(b"GENERIC UAPI: file-backed and shared memory verified\n");
}

fn wait_status(child: u64) -> u64 {
    let mut status = 0u64;
    let address = &mut status as *mut u64 as u64;
    assert_eq!(call(SYS_WAIT, child, address, WAIT_BLOCKING), child);
    status
}

fn verify_ipc() {
    let mut pipe = [0u64; 2];
    assert_eq!(call(SYS_PIPE, pipe.as_mut_ptr() as u64, 0, 0), 0);
    let [reader, writer] = pipe;
    let mut buffer = [0u8; 8];
    assert_eq!(read(SYS_READ, reader, &mut buffer), EAGAIN);
    assert_eq!(write(writer, b"pipe"), 4);
    let duplicate = call(SYS_DUP, writer, 0, 0);
    assert!(!is_error(duplicate));
    release_fd(writer);
    assert_eq!(read(SYS_READ, reader, &mut buffer), 4);
    assert_eq!(&buffer[..4], b"pipe");
    assert_eq!(read(SYS_READ, reader, &mut buffer), EAGAIN);
    release_fd(duplicate);
    assert_eq!(read(SYS_READ, reader, &mut buffer), 0);
    release_fd(reader);

    assert_eq!(call(SYS_PIPE, pipe.as_mut_ptr() as u64, 0, 0), 0);
    release_fd(pipe[0]);
    assert_eq!(write(pipe[1], b"x"), EPIPE);
    release_fd(pipe[1]);

    let child = path_call(SYS_SPAWN, b"/bin/preempt-long", 0);
    assert!(!is_error(child));
    pause();
    assert_eq!(call(SYS_KILL, child, SIGTERM, 0), 0);
    assert_eq!(wait_status(child), 128 + SIGTERM);
    let mut status = 0u64;
    assert_eq!(
        call(SYS_WAIT, child, &mut status as *mut u64 as u64, 0),
        ECHILD
    );
    assert_eq!(call(SYS_KILL, 1, SIGKILL, 0), ENOENT);
    print(b"GENERIC UAPI: pipe and termination signal verified\n");
}

fn verify_blocking_pipes() {
    let [reader, writer] = blocking_pipe();
    let child = call(SYS_FORK, 0, 0, 0);
    assert!(!is_error(child));
    if child == 0 {
        release_fd(writer);
        let mut bytes = [0; 5];
        assert_eq!(read(SYS_READ, reader, &mut bytes), 5);
        assert_eq!(&bytes, b"ready");
        assert_eq!(read(SYS_READ, reader, &mut bytes), 0);
        exit(0);
    }
    release_fd(reader);
    pause();
    let mut status = 0u64;
    assert_eq!(
        call(SYS_WAIT, child, &mut status as *mut u64 as u64, 0),
        EAGAIN
    );
    assert_eq!(write(writer, b"ready"), 5);
    pause();
    release_fd(writer);
    assert_eq!(wait_status(child), 0);

    let [reader, writer] = blocking_pipe();
    let child = call(SYS_FORK, 0, 0, 0);
    assert!(!is_error(child));
    if child == 0 {
        release_fd(reader);
        assert_eq!(write(writer, &[0xA5; 4096]), 4096);
        assert_eq!(write(writer, b"extra"), 5);
        exit(0);
    }
    release_fd(writer);
    pause();
    let mut buffer = [0; 4096];
    assert_eq!(read(SYS_READ, reader, &mut buffer[..5]), 5);
    assert_eq!(&buffer[..5], &[0xA5; 5]);
    assert_eq!(wait_status(child), 0);
    assert_eq!(read(SYS_READ, reader, &mut buffer), 4096);
    assert_eq!(&buffer[4091..], b"extra");
    release_fd(reader);

    let [reader, writer] = blocking_pipe();
    let child = call(SYS_FORK, 0, 0, 0);
    assert!(!is_error(child));
    if child == 0 {
        release_fd(writer);
        let _ = read(SYS_READ, reader, &mut [0]);
        exit(1);
    }
    release_fd(reader);
    pause();
    assert_eq!(call(SYS_KILL, child, SIGTERM, 0), 0);
    assert_eq!(wait_status(child), 128 + SIGTERM);
    release_fd(writer);
    print(b"GENERIC UAPI: blocking pipe wakeups verified\n");
}

fn blocking_pipe() -> [u64; 2] {
    let mut pipe = [0u64; 2];
    assert_eq!(
        call(SYS_PIPE, pipe.as_mut_ptr() as u64, PIPE_BLOCKING, 0),
        0
    );
    pipe
}

fn verify_signals() {
    let pid = call(SYS_GETPID, 0, 0, 0);
    assert!(!is_error(pid));
    let entry = probe_signal_handler as *const () as u64;
    let restorer = probe_sigreturn as *const () as u64;
    assert_eq!(call(SYS_SIGRETURN, 0, 0, 0), EINVAL);
    assert_eq!(call(SYS_SIGACTION, SIGKILL, entry, restorer), EINVAL);
    assert_eq!(call(SYS_SIGACTION, SIGUSR1, entry, restorer), 0);
    assert_eq!(call(SYS_SIGACTION, SIGUSR2, entry, restorer), 0);

    let mask = 1 << (SIGUSR1 - 1);
    assert_eq!(call(SYS_SIGMASK, SIGMASK_BLOCK, mask, 0), 0);
    assert_eq!(call(SYS_KILL, pid, SIGUSR1, 0), 0);
    assert_eq!(call(SYS_KILL, pid, SIGUSR1, 0), 0);
    pause();
    assert_eq!(SIGNAL_COUNT.load(Ordering::SeqCst), 0);

    assert_eq!(call(SYS_SIGMASK, SIGMASK_UNBLOCK, mask, 0), mask);
    pause();
    assert_eq!(SIGNAL_COUNT.load(Ordering::SeqCst), 2);
    assert_eq!(call(SYS_SIGMASK, SIGMASK_BLOCK, 0, 0), 0);
    assert_eq!(call(SYS_SIGACTION, SIGUSR2, 1, 0), entry);
    assert_eq!(call(SYS_KILL, pid, SIGUSR2, 0), 0);
    pause();
    assert_eq!(SIGNAL_COUNT.load(Ordering::SeqCst), 2);
    print(b"GENERIC UAPI: signal masks and safe handler return verified\n");
}

extern "C" fn probe_signal_handler(signal: u64) {
    match signal {
        SIGUSR1 => {
            assert_eq!(SIGNAL_COUNT.fetch_add(1, Ordering::SeqCst), 0);
            let pid = call(SYS_GETPID, 0, 0, 0);
            assert_eq!(call(SYS_KILL, pid, SIGUSR2, 0), 0);
            pause();
            assert_eq!(SIGNAL_COUNT.load(Ordering::SeqCst), 1);
        }
        SIGUSR2 => assert_eq!(SIGNAL_COUNT.fetch_add(1, Ordering::SeqCst), 1),
        _ => panic!("unexpected signal"),
    }
}

fn verify_storage() {
    let fixture = path_call(SYS_OPEN, b"/mnt/.generic-smoke-fixture", OPEN_READ);
    if fixture == ENOENT {
        return;
    }
    assert!(!is_error(fixture));
    let expected = b"generic-storage-smoke-v1";
    let mut buffer = [0; 32];
    let actual = read(SYS_READ, fixture, &mut buffer);
    release_fd(fixture);
    if actual != expected.len() as u64 || &buffer[..expected.len()] != expected {
        return;
    }

    let path = b"/mnt/.generic-userspace-persist";
    let marker = b"generic-userspace-persistence-v1";
    let fd = path_call(SYS_OPEN, path, OPEN_READ);
    if fd == ENOENT {
        let fd = path_call(SYS_OPEN, path, OPEN_WRITE | OPEN_CREATE);
        assert!(!is_error(fd));
        assert_eq!(write(fd, marker), marker.len() as u64);
        release_fd(fd);
        print(b"GENERIC UAPI: wrote the storage marker\n");
    } else {
        assert!(!is_error(fd));
        assert_eq!(read(SYS_READ, fd, &mut buffer), marker.len() as u64);
        assert_eq!(&buffer[..marker.len()], marker);
        release_fd(fd);
        print(b"GENERIC UAPI: recovered the storage marker\n");
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    use core::fmt::{self, Write};

    struct Output;
    impl Write for Output {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            print(text.as_bytes());
            Ok(())
        }
    }

    let _ = writeln!(Output, "GENERIC UAPI: probe failed: {info}");
    exit(1);
}
