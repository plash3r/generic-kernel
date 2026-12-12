#![no_std]
#![no_main]

use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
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
    let result: u64;
    // SAFETY: unknown syscall takes no arguments. SYSCALL clobbers RCX and R11.
    unsafe {
        asm!("syscall", inlateout("rax") u64::MAX => result, out("rcx") _, out("r11") _);
    }
    assert_eq!(result, (-38i64) as u64);
    assert_eq!(path_call(SYS_SPAWN, b"/bin/linux-probe", 2), EINVAL);
    let child = path_call(SYS_SPAWN, b"/bin/linux-probe", SPAWN_LINUX_X86_64);
    assert!(!is_error(child));
    assert_eq!(wait_status(child), 42);
    print(b"GENERIC UAPI: Linux child reaped\n");
    let musl = path_call(SYS_SPAWN, b"/bin/musl-probe", SPAWN_LINUX_X86_64);
    if musl != ENOENT {
        assert!(!is_error(musl));
        assert_eq!(wait_status(musl), 43);
        print(b"GENERIC UAPI: musl child reaped\n");
    }
    let path = b"/tmp/uapi-probe";
    let fd = path_call(SYS_OPEN, path, OPEN_CREATE | OPEN_READ | OPEN_WRITE);
    assert!(!is_error(fd));
    assert_eq!(write(fd, b"abcd"), 4);
    let child = path_call(
        SYS_SPAWN,
        b"/bin/busybox\0echo\0GENERIC BUSYBOX: echo",
        SPAWN_LINUX_X86_64,
    );
    if child != ENOENT {
        assert!(!is_error(child));
        assert_eq!(wait_status(child), 0);
        let cat = path_call(
            SYS_SPAWN,
            b"/bin/busybox\0cat\0/tmp/uapi-probe",
            SPAWN_LINUX_X86_64,
        );
        assert!(!is_error(cat));
        assert_eq!(wait_status(cat), 0);
        print(b"\n");
        let shell = path_call(
            SYS_SPAWN,
            b"/bin/busybox\0sh\0-c\0test -f /tmp/uapi-probe && echo GENERIC BUSYBOX: shell $PATH",
            SPAWN_LINUX_X86_64,
        );
        assert!(!is_error(shell));
        assert_eq!(wait_status(shell), 0);
        let pipeline = path_call(
            SYS_SPAWN,
            b"/bin/busybox\0sh\0-c\0echo generic | busybox cat",
            SPAWN_LINUX_X86_64,
        );
        assert!(!is_error(pipeline));
        assert_eq!(wait_status(pipeline), 0);
        print(b"GENERIC BUSYBOX: children reaped\n");
    }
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
    verify_threads();
    verify_blocking_pipes();
    verify_storage();
    verify_fat32();
    verify_ext2();
    verify_permissions();

    assert_eq!(call(SYS_INPUT_FLUSH, 0, 0, 0), 0);
    assert_eq!(call(SYS_SET_IDS, 1000, 1001, 0), 0);
    assert_eq!(call(SYS_INPUT_FLUSH, 0, 0, 0), EPERM);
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

const THREAD_STACK: u64 = 4 * 4096;
static THREAD_STARTED: AtomicU32 = AtomicU32::new(0);
static THREAD_GATE: AtomicU32 = AtomicU32::new(0);
static THREAD_SIGNAL: AtomicU32 = AtomicU32::new(0);
static THREAD_PID: AtomicU64 = AtomicU64::new(0);
static MAIN_TLS: u64 = 0xA1;
static FIRST_TLS: u64 = 0xB2;
static SECOND_TLS: u64 = 0xC3;

fn thread_stack() -> u64 {
    let base = call(SYS_MMAP, 0, THREAD_STACK, PROT_READ | PROT_WRITE);
    assert!(!is_error(base));
    base
}

fn start_thread(entry: extern "C" fn(u64) -> !, base: u64, arg: u64, tls: &'static u64) -> u64 {
    let start = ThreadStart {
        entry: entry as usize as u64,
        stack_top: base + THREAD_STACK,
        argument: arg,
        fs_base: tls as *const u64 as u64,
    };
    let tid = call(SYS_THREAD_CREATE, &start as *const ThreadStart as u64, 0, 0);
    assert!(!is_error(tid));
    tid
}

fn join_thread(tid: u64, expected: u64) {
    let mut status = u64::MAX;
    let address = &mut status as *mut u64 as u64;
    assert_eq!(call(SYS_THREAD_JOIN, tid, address, WAIT_BLOCKING), tid);
    assert_eq!(status, expected);
    assert_eq!(call(SYS_THREAD_JOIN, tid, address, 0), ECHILD);
}

fn tls_value() -> u64 {
    let value: u64;
    // SAFETY: the calling probe thread installed a mapped, immutable TLS word.
    unsafe {
        asm!("mov {}, fs:[0]", out(reg) value, options(nostack, readonly, preserves_flags));
    }
    value
}

fn thread_exit(status: u64) -> ! {
    call(SYS_THREAD_EXIT, status, 0, 0);
    unreachable!("thread returned from SYS_THREAD_EXIT");
}

extern "C" fn sharing_thread(value: u64) -> ! {
    assert_eq!(call(SYS_GETPID, 0, 0, 0), THREAD_PID.load(Ordering::SeqCst));
    assert_ne!(call(SYS_GETTID, 0, 0, 0), call(SYS_GETPID, 0, 0, 0));
    assert_eq!(tls_value(), value);

    THREAD_STARTED.fetch_add(1, Ordering::SeqCst);
    while THREAD_GATE.load(Ordering::SeqCst) == 0 {
        core::hint::spin_loop();
    }
    let gate = THREAD_GATE.as_ptr() as u64;
    assert_eq!(tls_value(), value);
    assert_eq!(call(SYS_FUTEX_WAIT, gate, 1, 0), 0);
    assert_eq!(tls_value(), value);
    thread_exit(value);
}

extern "C" fn interrupted_thread(signal_mask: u64) -> ! {
    assert_eq!(
        call(SYS_SIGMASK, SIGMASK_UNBLOCK, signal_mask, 0),
        signal_mask
    );
    THREAD_STARTED.store(1, Ordering::SeqCst);
    assert_eq!(
        call(SYS_FUTEX_WAIT, THREAD_GATE.as_ptr() as u64, 0, 0),
        EINTR
    );
    assert_eq!(THREAD_SIGNAL.load(Ordering::SeqCst), 1);
    thread_exit(42);
}

extern "C" fn thread_signal_handler(signal: u64) {
    assert_eq!(signal, SIGUSR2);
    THREAD_SIGNAL.fetch_add(1, Ordering::SeqCst);
}

extern "C" fn parked_thread(_: u64) -> ! {
    THREAD_STARTED.store(1, Ordering::SeqCst);
    call(SYS_FUTEX_WAIT, THREAD_GATE.as_ptr() as u64, 0, 0);
    panic!("retiring process resumed a parked thread");
}

fn verify_threads() {
    let pid = call(SYS_GETPID, 0, 0, 0);
    assert_eq!(call(SYS_GETTID, 0, 0, 0), pid);
    THREAD_PID.store(pid, Ordering::SeqCst);
    let fs_base = &MAIN_TLS as *const u64 as u64;
    assert_eq!(call(SYS_SET_FS_BASE, 1 << 39, 0, 0), EINVAL);
    assert_eq!(call(SYS_SET_FS_BASE, fs_base, 0, 0), 0);
    assert_eq!(call(SYS_GET_FS_BASE, 0, 0, 0), fs_base);
    assert_eq!(tls_value(), MAIN_TLS);

    let stack1 = thread_stack();
    let stack2 = thread_stack();
    let gate = THREAD_GATE.as_ptr() as u64;
    let invalid_start = ThreadStart {
        entry: stack1,
        stack_top: stack2 + THREAD_STACK,
        argument: 0,
        fs_base: 0,
    };
    assert_eq!(
        call(
            SYS_THREAD_CREATE,
            &invalid_start as *const ThreadStart as u64,
            0,
            0
        ),
        EFAULT
    );
    let first = start_thread(sharing_thread, stack1, FIRST_TLS, &FIRST_TLS);
    let second = start_thread(sharing_thread, stack2, SECOND_TLS, &SECOND_TLS);
    assert_ne!(first, second);
    assert_eq!(call(SYS_THREAD_JOIN, pid, 0, WAIT_BLOCKING), EINVAL);
    assert_eq!(call(SYS_THREAD_JOIN, first, 0, 0), EAGAIN);
    assert_eq!(path_call(SYS_EXEC, b"/bin/init", 0), EBUSY);

    assert_eq!(call(SYS_FUTEX_WAIT, gate + 1, 0, 0), EINVAL);
    assert_eq!(call(SYS_FUTEX_WAIT, 0, 0, 0), EFAULT);
    assert_eq!(call(SYS_FUTEX_WAIT, gate, 1, 0), EAGAIN);
    while THREAD_STARTED.load(Ordering::SeqCst) != 2 {
        core::hint::spin_loop();
    }
    assert_eq!(tls_value(), MAIN_TLS);
    THREAD_GATE.store(1, Ordering::SeqCst);
    assert_eq!(call(SYS_FUTEX_WAKE, gate, 0, 0), 0);
    for limit in [1, 2] {
        let woken = loop {
            let count = call(SYS_FUTEX_WAKE, gate, limit, 0);
            if count != 0 {
                break count;
            }
            pause();
        };
        assert_eq!(woken, 1);
    }
    assert_eq!(call(SYS_FUTEX_WAKE, gate, 2, 0), 0);
    // Failing to copy the join status must retain the exit record.
    assert_eq!(call(SYS_THREAD_JOIN, first, 0, WAIT_BLOCKING), EFAULT);
    join_thread(first, FIRST_TLS);
    join_thread(second, SECOND_TLS);
    assert_eq!(tls_value(), MAIN_TLS);
    assert_eq!(call(SYS_MUNMAP, stack2, THREAD_STACK, 0), 0);

    THREAD_STARTED.store(0, Ordering::SeqCst);
    THREAD_GATE.store(0, Ordering::SeqCst);
    let mask = 1 << (SIGUSR2 - 1);
    let handler = thread_signal_handler as *const () as u64;
    let restorer = probe_sigreturn as *const () as u64;
    assert_eq!(call(SYS_SIGACTION, SIGUSR2, handler, restorer), 1);
    assert_eq!(call(SYS_SIGMASK, SIGMASK_BLOCK, mask, 0), 0);
    let tid = start_thread(interrupted_thread, stack1, mask, &FIRST_TLS);
    while THREAD_STARTED.load(Ordering::SeqCst) == 0 {
        pause();
    }
    pause();
    assert_eq!(call(SYS_KILL, pid, SIGUSR2, 0), 0);
    join_thread(tid, 42);
    assert_eq!(call(SYS_SIGMASK, SIGMASK_UNBLOCK, mask, 0), mask);

    for expected in [73, 132, 128 + SIGTERM] {
        let child = call(SYS_FORK, 0, 0, 0);
        assert!(!is_error(child));
        if child == 0 {
            assert_eq!(tls_value(), MAIN_TLS);
            THREAD_STARTED.store(0, Ordering::SeqCst);
            let parked = start_thread(parked_thread, stack1, 0, &SECOND_TLS);
            while THREAD_STARTED.load(Ordering::SeqCst) == 0 {
                pause();
            }
            pause();
            match expected {
                73 => exit(73),
                // SAFETY: the smoke case deliberately raises a userspace #UD.
                132 => unsafe {
                    asm!("ud2", options(noreturn));
                },
                _ => {
                    let child_pid = call(SYS_GETPID, 0, 0, 0);
                    assert_eq!(call(SYS_KILL, child_pid, SIGTERM, 0), 0);
                    let mut status = 0u64;
                    call(
                        SYS_THREAD_JOIN,
                        parked,
                        &mut status as *mut u64 as u64,
                        WAIT_BLOCKING,
                    );
                    panic!("blocking join delayed a pending termination signal");
                }
            }
        }
        assert_eq!(wait_status(child), expected);
    }
    assert_eq!(call(SYS_MUNMAP, stack1, THREAD_STACK, 0), 0);
    assert_eq!(call(SYS_SET_FS_BASE, 0, 0, 0), 0);
    print(b"GENERIC UAPI: native threads, TLS and futex verified\n");
}

fn verify_permissions() {
    let owned_dir = b"/tmp/owned";
    let shared_file = b"/tmp/owned/group";
    let private_file = b"/tmp/owned/owner-class";
    let program = b"/bin/preempt-short";
    let create = OPEN_WRITE | OPEN_CREATE;
    let owner = pack_owner(1000, 1001);
    assert_eq!(path_call(SYS_MKDIR, owned_dir, 0), 0);
    assert_eq!(path_call(SYS_CHOWN, owned_dir, owner), 0);

    let fd = path_call(SYS_OPEN, shared_file, create);
    assert!(!is_error(fd));
    assert_eq!(write(fd, b"group-read-write"), 16);
    release_fd(fd);
    assert_eq!(path_call(SYS_CHOWN, shared_file, pack_owner(2000, 1001)), 0);
    assert_eq!(path_call(SYS_CHMOD, shared_file, 0o660), 0);

    let fd = path_call(SYS_OPEN, private_file, create);
    assert!(!is_error(fd));
    release_fd(fd);
    assert_eq!(path_call(SYS_CHOWN, private_file, owner), 0);
    assert_eq!(path_call(SYS_CHMOD, private_file, 0o040), 0);
    assert_eq!(path_call(SYS_CHMOD, program, 0o700), 0);

    let child = call(SYS_FORK, 0, 0, 0);
    assert!(!is_error(child));
    if child == 0 {
        assert_eq!(call(SYS_SET_IDS, 1000, 1001, 0), 0);
        let owned_file = b"/tmp/owned/new";
        let fd = path_call(SYS_OPEN, owned_file, create);
        assert!(!is_error(fd));
        release_fd(fd);
        let mut permissions = FilePermissions::default();
        assert_eq!(
            path_call(
                SYS_STAT_PERMISSIONS,
                owned_file,
                &mut permissions as *mut FilePermissions as u64
            ),
            0
        );
        assert_eq!(
            permissions,
            FilePermissions {
                uid: 1000,
                gid: 1001,
                mode: 0o644
            }
        );
        assert_eq!(path_call(SYS_CHOWN, owned_file, 0), EPERM);
        assert_eq!(path_call(SYS_CHMOD, owned_file, 0o600), 0);
        assert_eq!(path_call(SYS_CHMOD, shared_file, 0o777), EPERM);
        assert_eq!(path_call(SYS_OPEN, private_file, OPEN_READ), EPERM);
        assert_eq!(path_call(SYS_EXEC, program, 0), EPERM);
        assert_eq!(path_call(SYS_SPAWN, program, 0), EPERM);
        assert_eq!(path_call(SYS_OPEN, b"/etc/README", create), EPERM);
        let fd = path_call(SYS_OPEN, shared_file, OPEN_READ | OPEN_WRITE);
        assert!(!is_error(fd));
        let mut byte = [0];
        assert_eq!(read(SYS_READ, fd, &mut byte), 1);
        assert_eq!(byte, [b'g']);
        assert_eq!(write(fd, b"R"), 1);
        release_fd(fd);
        assert_eq!(path_call(SYS_MKDIR, b"/tmp/owned/sub", 0), 0);
        assert_eq!(path_call(SYS_REMOVE, b"/tmp/owned/sub", 0), 0);
        assert_eq!(path_call(SYS_REMOVE, owned_file, 0), 0);
        exit(0);
    }
    assert_eq!(wait_status(child), 0);
    assert_eq!(path_call(SYS_CHMOD, program, 0o755), 0);
    assert_eq!(path_call(SYS_CHMOD, owned_dir, 0o700), 0);

    let child = call(SYS_FORK, 0, 0, 0);
    assert!(!is_error(child));
    if child == 0 {
        assert_eq!(call(SYS_SET_IDS, 1002, 1001, 0), 0);
        assert_eq!(path_call(SYS_KIND, shared_file, 0), EPERM);
        assert_eq!(path_call(SYS_OPEN, b"/tmp/owned/../visible", create), EPERM);
        exit(0);
    }
    assert_eq!(wait_status(child), 0);
    assert_eq!(path_call(SYS_REMOVE, shared_file, 0), 0);
    assert_eq!(path_call(SYS_REMOVE, private_file, 0), 0);
    assert_eq!(path_call(SYS_REMOVE, owned_dir, 0), 0);
    print(b"GENERIC UAPI: inode permissions and pathname search verified\n");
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

fn verify_fat32() {
    // This file is written to the fixture with mtools on the host.
    let seed = path_call(SYS_OPEN, b"/mnt/host long name.txt", OPEN_READ);
    if seed == ENOENT {
        return;
    }
    assert!(!is_error(seed));
    let mut buffer = [0; 1024];
    let len = read(SYS_READ, seed, &mut buffer);
    assert_eq!(len, 17);
    assert_eq!(&buffer[..17], b"fat32-host-marker");
    release_fd(seed);

    let directory = b"/mnt/Guest data";
    let path = b"/mnt/Guest data/Guest long marker.bin";
    let fd = path_call(SYS_OPEN, path, OPEN_READ);
    if fd == ENOENT {
        assert_eq!(path_call(SYS_MKDIR, directory, 0), 0);
        let temp = b"/mnt/Guest data/deleted temporary file.bin";
        let opened = path_call(SYS_OPEN, temp, OPEN_CREATE | OPEN_WRITE);
        assert!(!is_error(opened));
        assert_eq!(write(opened, &[0xA5; 1024]), 1024);
        release_fd(opened);
        assert_eq!(path_call(SYS_REMOVE, temp, 0), 0);
        assert_eq!(path_call(SYS_KIND, temp, 0), ENOENT);

        let marker = path_call(SYS_OPEN, path, OPEN_CREATE | OPEN_READ | OPEN_WRITE);
        assert!(!is_error(marker));
        assert_eq!(call(SYS_SEEK, marker, 900, 0), 900);
        assert_eq!(write(marker, &[0x47; 700]), 700);
        assert_eq!(call(SYS_SEEK, marker, 896, 0), 896);
        assert_eq!(read(SYS_READ, marker, &mut buffer[..8]), 8);
        assert_eq!(buffer[..8], [0, 0, 0, 0, 0x47, 0x47, 0x47, 0x47]);
        release_fd(marker);
        let truncated = path_call(SYS_OPEN, path, OPEN_WRITE | OPEN_TRUNCATE);
        assert!(!is_error(truncated));
        assert_eq!(write(truncated, b"generic-fat32-persisted"), 23);
        release_fd(truncated);
        print(b"GENERIC UAPI: FAT32 changes written\n");
    } else {
        assert!(!is_error(fd));
        assert_eq!(read(SYS_READ, fd, &mut buffer), 23);
        assert_eq!(&buffer[..23], b"generic-fat32-persisted");
        release_fd(fd);
        let directory = path_call(SYS_OPEN, directory, OPEN_READ);
        assert!(!is_error(directory));
        let size = read(SYS_READDIR, directory, &mut buffer);
        assert_eq!(size, 21);
        assert_eq!(&buffer[..21], b"Guest long marker.bin");
        assert_eq!(read(SYS_READDIR, directory, &mut buffer), 0);
        release_fd(directory);
        print(b"GENERIC UAPI: FAT32 changes recovered\n");
    }
}

fn verify_ext2() {
    let seed = path_call(SYS_OPEN, b"/mnt/EXT2-FIXTURE", OPEN_READ);
    if seed == ENOENT {
        return;
    }
    assert!(!is_error(seed));
    let mut buffer = [0; 64];
    let length = read(SYS_READ, seed, &mut buffer);
    release_fd(seed);
    assert_eq!(length, 16);
    assert_eq!(&buffer[..16], b"ext2-host-marker");
    let host_file = path_call(SYS_OPEN, b"/mnt/Linux indirect data.bin", OPEN_READ);
    assert!(!is_error(host_file));
    assert_eq!(call(SYS_SEEK, host_file, 285_001, 0), 285_001);
    assert_eq!(read(SYS_READ, host_file, &mut buffer), 64);
    assert!(buffer.iter().all(|&byte| byte == b'L'));
    release_fd(host_file);

    let directory = b"/mnt/Generic files";
    let path = b"/mnt/Generic files/Sparse indirect.bin";
    const MARKER: &[u8] = b"generic-ext2-persisted";
    const OFFSET: u64 = 300 * 1024 + 3;
    let fd = path_call(SYS_OPEN, path, OPEN_READ);
    if fd == ENOENT {
        assert_eq!(path_call(SYS_MKDIR, directory, 0), 0);
        let temp_dir = b"/mnt/Generic files/temp";
        let temp_file = b"/mnt/Generic files/temp/reclaim";
        assert_eq!(path_call(SYS_MKDIR, temp_dir, 0), 0);
        let fd = path_call(SYS_OPEN, temp_file, OPEN_CREATE | OPEN_WRITE);
        assert!(!is_error(fd));
        assert_eq!(call(SYS_SEEK, fd, OFFSET, 0), OFFSET);
        assert_eq!(write(fd, b"reclaim"), 7);
        release_fd(fd);
        let fd = path_call(SYS_OPEN, temp_file, OPEN_TRUNCATE | OPEN_WRITE);
        assert!(!is_error(fd));
        assert_eq!(write(fd, b"again"), 5);
        release_fd(fd);
        assert_eq!(path_call(SYS_REMOVE, temp_file, 0), 0);
        assert_eq!(path_call(SYS_REMOVE, temp_dir, 0), 0);

        let fd = path_call(SYS_OPEN, path, OPEN_CREATE | OPEN_WRITE);
        assert!(!is_error(fd));
        assert_eq!(call(SYS_SEEK, fd, OFFSET, 0), OFFSET);
        assert_eq!(write(fd, MARKER), MARKER.len() as u64);
        release_fd(fd);
        assert_eq!(path_call(SYS_CHOWN, path, pack_owner(70_000, 80_000)), 0);
        assert_eq!(path_call(SYS_CHMOD, path, 0o640), 0);
        print(b"GENERIC UAPI: ext2 changes written\n");
    } else {
        assert!(!is_error(fd));
        assert_eq!(call(SYS_SEEK, fd, OFFSET - 64, 0), OFFSET - 64);
        assert_eq!(read(SYS_READ, fd, &mut buffer), 64);
        assert_eq!(buffer, [0; 64]);
        assert_eq!(read(SYS_READ, fd, &mut buffer), MARKER.len() as u64);
        assert_eq!(&buffer[..MARKER.len()], MARKER);
        release_fd(fd);

        let mut permissions = FilePermissions::default();
        assert_eq!(
            path_call(
                SYS_STAT_PERMISSIONS,
                path,
                &mut permissions as *mut FilePermissions as u64
            ),
            0
        );
        assert_eq!(
            permissions,
            FilePermissions {
                uid: 70_000,
                gid: 80_000,
                mode: 0o640
            }
        );
        print(b"GENERIC UAPI: ext2 changes recovered\n");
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
