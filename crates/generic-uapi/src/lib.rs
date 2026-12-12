#![no_std]

pub const ABI_VERSION: u32 = 1;

pub const SYS_EXIT: u64 = 0;
pub const SYS_TICKS: u64 = 1;
pub const SYS_WRITE: u64 = 2;
pub const SYS_DISPLAY_INFO: u64 = 3;
pub const SYS_DISPLAY_PRESENT: u64 = 4;
pub const SYS_INPUT_POLL: u64 = 5;
pub const SYS_READ: u64 = 6;
pub const SYS_SPAWN: u64 = 7;
pub const SPAWN_LINUX_X86_64: u64 = 1;
pub const SYS_WAIT: u64 = 8;
pub const SYS_PAUSE: u64 = 9;

pub const SYS_OPEN: u64 = 10;
pub const SYS_CLOSE: u64 = 11;
pub const SYS_DUP: u64 = 12;
pub const SYS_SEEK: u64 = 13;
pub const SYS_READDIR: u64 = 14;
pub const SYS_KIND: u64 = 15;
pub const SYS_MKDIR: u64 = 16;
pub const SYS_REMOVE: u64 = 17;
pub const SYS_GET_ID: u64 = 18;
pub const SYS_SET_IDS: u64 = 19;
pub const SYS_POWER: u64 = 20;
pub const SYS_MMAP: u64 = 21;
pub const SYS_MUNMAP: u64 = 22;
pub const SYS_MPROTECT: u64 = 23;
pub const SYS_BRK: u64 = 24;
pub const SYS_PIPE: u64 = 25;
pub const SYS_KILL: u64 = 26;
pub const SYS_EXEC: u64 = 27;
pub const SYS_FORK: u64 = 28;
pub const SYS_MMAP_FILE: u64 = 29;
pub const SYS_SHM_CREATE: u64 = 30;
pub const SYS_MMAP_SHARED: u64 = 31;
pub const SYS_SIGACTION: u64 = 32;
pub const SYS_SIGMASK: u64 = 33;
pub const SYS_SIGRETURN: u64 = 34;
pub const SYS_GETPID: u64 = 35;
pub const SYS_THREAD_CREATE: u64 = 36;
pub const SYS_THREAD_EXIT: u64 = 37;
pub const SYS_THREAD_JOIN: u64 = 38;
pub const SYS_GETTID: u64 = 39;
pub const SYS_SET_FS_BASE: u64 = 40;
pub const SYS_GET_FS_BASE: u64 = 41;
pub const SYS_FUTEX_WAIT: u64 = 42;
pub const SYS_FUTEX_WAKE: u64 = 43;

pub const SYS_STAT_PERMISSIONS: u64 = 44;
pub const SYS_CHMOD: u64 = 45;
pub const SYS_CHOWN: u64 = 46;
pub const SYS_INPUT_FLUSH: u64 = 47;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct FilePermissions {
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
}

pub const fn pack_owner(uid: u32, gid: u32) -> u64 {
    (uid as u64) | ((gid as u64) << 32)
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct ThreadStart {
    pub entry: u64,
    pub stack_top: u64,
    pub argument: u64,
    pub fs_base: u64,
}

pub const SIGKILL: u64 = 9;
pub const SIGUSR1: u64 = 10;
pub const SIGUSR2: u64 = 12;
pub const SIGTERM: u64 = 15;

pub const SIGMASK_BLOCK: u64 = 0;
pub const SIGMASK_UNBLOCK: u64 = 1;
pub const SIGMASK_SET: u64 = 2;

pub const PROT_NONE: u64 = 0;
pub const PROT_READ: u64 = 1;
pub const PROT_WRITE: u64 = 2;
pub const PROT_EXEC: u64 = 4;

pub const PIPE_BLOCKING: u64 = 1;
pub const WAIT_BLOCKING: u64 = 1;

pub const OPEN_READ: u64 = 1;
pub const OPEN_WRITE: u64 = 2;
pub const OPEN_CREATE: u64 = 4;
pub const OPEN_TRUNCATE: u64 = 8;
pub const OPEN_APPEND: u64 = 16;

pub const ENOSYS: u64 = (-2i64) as u64;
pub const EBADF: u64 = (-3i64) as u64;
pub const EFAULT: u64 = (-4i64) as u64;
pub const E2BIG: u64 = (-5i64) as u64;
pub const EINVAL: u64 = (-6i64) as u64;
pub const ENODEV: u64 = (-7i64) as u64;
pub const ENOENT: u64 = (-9i64) as u64;
pub const ECHILD: u64 = (-10i64) as u64;
pub const EAGAIN: u64 = (-11i64) as u64;
pub const EIO: u64 = (-12i64) as u64;
pub const EMFILE: u64 = (-13i64) as u64;
pub const EPERM: u64 = (-14i64) as u64;
pub const EBUSY: u64 = (-15i64) as u64;
pub const EROFS: u64 = (-16i64) as u64;
pub const ENOMEM: u64 = (-17i64) as u64;
pub const EPIPE: u64 = (-18i64) as u64;
pub const EINTR: u64 = (-25i64) as u64;
pub const ELOOP: u64 = (-26i64) as u64;
pub const EEXIST: u64 = (-27i64) as u64;
pub const ENAMETOOLONG: u64 = (-28i64) as u64;
