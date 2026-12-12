# Generic userspace ABI

On x86_64 the Generic ABI uses a DPL3 interrupt gate at vector `0x80`. Call
numbers and results are in RAX. The first three arguments are in RDI, RSI and
RDX. `crates/generic-uapi` publishes native ABI version 1, including its
error values. The native call numbering is independent of Linux x86_64.

The first six calls retain their original numbers and data formats. They cover
exit, ticks, write, display information and presentation, and input polling.
The additional calls support serial and file reads, spawning or replacing the process image with a static ELF at an absolute
path, waiting for a child, pausing until a scheduler tick, file
descriptors, basic filesystem operations, UID/GID and power controls. Pointer
ranges are validated against the current address space. The native wait call
reaps a child after copying its status successfully, and target PID 0 selects
any child of the caller. `WAIT_BLOCKING` parks the task in the child's exit
queue instead of returning `EAGAIN`. PID 1 uses this mode to reap services.

Each scheduled process owns a private CR3 and user mappings. Threads in the
process share its mappings, descriptors and credentials. Timer interrupts
save each thread's registers, hardware frame and x87/SSE state. The scheduler
switches at safe points with the kernel address space active. The single-CPU
implementation uses the baseline FXSAVE format. An unhandled user exception
ends the thread group and reports a signal-style process wait status.

- `thread_create(&ThreadStart)` takes an executable entry address, the
  16-byte-aligned top of a writable userspace stack, an initial argument in
  RDI and an FS base. Each stack belongs to userspace and must stay mapped
  until its thread exits. The entry function must call `thread_exit` because
  returning raises a fault. `getpid` is shared by the process and its initial thread has the
  same value for `gettid`. Threads created later have distinct TIDs.
- `thread_exit(status)` exits the caller. `thread_join(tid, &status, flags)`
  collects another thread in the same process after copying out its status.
  `WAIT_BLOCKING` parks the caller until exit. A process can hold 32 records
  including its initial thread and exited threads awaiting join.
  `exit(status)` terminates the whole group. The process releases its
  address space and descriptors when the last thread exits.
- `set_fs_base(address)` and `get_fs_base()` access the caller's x86_64 TLS
  base. Fork copies the caller's TLS base and creates one thread in the
  child. Native exec clears TLS and returns `EBUSY` if siblings are alive.
- `futex_wait(address, expected)` compares a naturally aligned 32-bit word
  and parks the thread if it matches. It returns `EAGAIN` if the value
  differs and `EINTR` if a signal interrupts the wait.
  `futex_wake(address, limit)` returns the number of threads woken, up to
  the supplied limit. The wait key is process-local and the caller must keep
  the word mapped throughout the wait. Shared-object keys and timed waits
  are future work.

During a normal boot, `/bin/init` is PID 1. It starts `/bin/generic-gui` when
available and starts the serial `/bin/sh` when the graphical service is
absent or exits. It reaps descendants and restarts the shell after exit.
The emergency COM1 console handles init startup or exit failures. The debug
image additionally provides the legacy framebuffer diagnostics as an init
failure fallback.

Create a root image and build the separate boot image to boot GenericFS as
the persistent root in QEMU.

```sh
bash scripts/rootfs.sh create
bash scripts/rootfs.sh boot
python3 scripts/run.py --rootfs
```

The boot image selects the entire attached VirtIO disk by default.
`bash scripts/rootfs.sh boot N` selects partition number `N` from its GPT or MBR.
Use `--storage-image` to attach that disk. The root needs `/bin/init`,
`/bin/sh` and the standard mount-point directories. The build-time selector
is carried in the boot ramdisk header. The kernel checks the disk and loads
the two executables for validation before selecting the root. Missing or
invalid roots fall back to the boot ramdisk without writing to the rejected
device. The standard boot image still uses ramfs with storage under `/mnt`.
`/tmp`, `/dev`, `/proc` and `/sys` are separate mounts in both boot modes.

The native anonymous VM calls are `mmap(hint, length, prot)`,
`munmap(address, length)`, `mprotect(address, length, prot)` and
`brk(address)`. Anonymous ranges are populated with zeroed pages on demand.
Unmapping releases frame references. W^X is enforced for loaded ELF
segments and mapped pages.

- `mmap_file(fd, length, prot)` maps from offset zero of a readable RAMFS,
  tmpfs or GenericFS file. Pages load on demand and a partial final page is
  zero-filled. Stores are private and do not write back to the file. The
  mapping holds the file open through descriptor close and partial unmaps.
- `shm_create(length)` returns a descriptor for an anonymous shared object.
  `mmap_shared(fd, hint, prot)` maps the entire object with a page-rounded
  length. Writable aliases see one another's stores, including after fork.
  These mappings cannot become executable. The last descriptor or mapping
  releases the object.


Native `fork()` resumes the child immediately after the system call with
return value zero. The parent receives the child's PID. The child inherits
credentials, descriptor references, the saved register state, VM ranges and
the program break. Writable private resident pages use Copy-on-Write, including
writes performed by kernel copyout. The child can be collected with
`wait` and can replace its image with native `exec`.

File descriptors are dynamic and inherited by spawned children. Duplicates
share an offset. An inode in use through a descriptor currently rejects
unlink. Anonymous pipes share data across inherited descriptors. Passing
`PIPE_BLOCKING` to `pipe` suspends reads on an empty pipe and writes on a full
pipe until progress is possible. Flags zero preserve nonblocking `EAGAIN`.
Closing an endpoint or sending a deliverable signal wakes its waiters. `SIGKILL` and default termination
for `SIGTERM` are delivered at safe scheduling boundaries. `sigaction`
supports custom handlers or ignore for `SIGTERM`, `SIGUSR1` and `SIGUSR2`.
Handlers and pending signals are process-wide. Each thread has its own mask
and saved handler state. `sigmask` operates on bits numbered from signal
minus one. `SIGKILL` remains
unmaskable. A custom handler receives the signal number as its first argument.
It returns through the supplied userspace restorer, which invokes
`sigreturn`; the saved CPU context remains in the kernel. A second handled
signal stays pending until the current handler returns.

The VFS checks directory search permissions on every traversed component and
uses the caller's primary UID and GID to select the owner, group or other
permission bits. File opens check requested access. Create and remove check
write and search on the parent. Spawn and exec require execute permission.
Open descriptors retain granted access after mode or credential changes.
UID 0 can bypass access checks. Regular executables require an execute bit
for every user. New files and directories use modes `0644` and `0755`.

`stat_permissions(path, len, &FilePermissions)` returns UID, GID and mode.
`chmod(path, len, mode)` accepts the low nine permission bits from the owner
or UID 0. `chown(path, len, pack_owner(uid, gid))` requires UID 0. The shell
exposes these operations through `stat PATH`, `chmod MODE PATH` and
`chown UID:GID PATH`.
Supplementary groups, sticky bits, set-ID bits, ACLs and umask remain future
work. The tmpfs root stays owned by UID 0 with mode `0755`.

UID/GID changes from root are supported, and device controls remain restricted.
Synchronous fault handlers, a Linux stack/ELF personality and extended CPU
state remain future work.

## Linux x86-64 preview

Pass `SPAWN_LINUX_X86_64` as the third argument of native `SYS_SPAWN`
to request a Linux startup stack. Zero selects the existing Generic stack.
Linux ET_EXEC and dynamically linked ET_DYN images must map their
program headers in a readable load segment. The kernel opens an absolute
PT_INTERP path with the caller's execute permissions and loads its ET_DYN
interpreter. The stack supplies AT_PHDR and AT_ENTRY for the application
and AT_BASE for the interpreter. The interpreter applies relocations in
userspace. PIE and interpreter bases are fixed, so ASLR remains open.
Nested interpreters and static PIE remain open. The additional shared
library test loads Alpine libz.so.1 via musl. File offsets must be page
aligned. Private mappings retain the file after close and use the size
at mapping time. The last partial page is zero filled. Access beyond it
faults without Linux SIGBUS delivery. Fixed replacements are restricted
to the Generic mmap arena and retain the W^X policy.
For Linux launches the length-delimited UTF-8 input contains an absolute
executable path followed by optional NUL-separated arguments (1024 bytes
total). The path becomes argv[0]. A trailing separator adds an empty argument.
The first stack page must fit all strings, pointers, PATH=/bin and the partial
auxiliary vector. AT_RANDOM remains open. The ELF file
limit is 2 MiB. The kernel heap is 8 MiB to hold the ramfs image, executable
copy and kernel allocations during loading.

Native int 0x80 retains Generic numbering. SYSCALL decodes the six Linux
x86-64 arguments and returns negative Linux errno values. Unknown calls
return -ENOSYS. The stack flag confers no privileges. The entry scratch
space and privilege stack are single-CPU only.

| Linux calls | Current scope |
|---|---|
| read, write, writev, close | Native descriptors, up to 4096 bytes per transfer |
| open, openat | Existing absolute UTF-8 paths, access mode, O_LARGEFILE and O_CLOEXEC |
| fcntl | F_GETFD and F_SETFD for FD_CLOEXEC |
| uname | Generic identity in x86-64 utsname layout |
| pipe, pipe2, dup, dup2 | Blocking anonymous pipes, zero pipe2 flags, up to 256 descriptor slots |
| fork | Copy-on-write address space, inherited descriptors and calling thread context |
| execve | Absolute UTF-8 executable paths, ET_EXEC or dynamic PIE, single-threaded callers, up to 64 argv and 64 envp entries sharing one startup page |
| wait4 | Positive PID or -1, blocking or WNOHANG, null rusage, exit and signal status |
| symlink, symlinkat, readlink, readlinkat | Absolute link paths only, relative or absolute UTF-8 targets, readlink returns bytes without a trailing NUL |
| stat, lstat, fstat (file descriptors backed by VFS nodes) | x86-64 layout, basic VFS metadata, one link assumed, no device, timestamp or allocation accounting |
| brk, mmap, munmap | Generic heap, private anonymous and file-backed mappings including MAP_FIXED |
| mprotect | VMA permissions and read-only sealing of eagerly mapped data pages for RELRO |
| arch_prctl | ARCH_SET_FS and ARCH_GET_FS |
| getpid, gettid, exit, exit_group | Native process and thread lifecycle |
| getuid, geteuid, getgid, getegid, setuid, setgid | Single native UID/GID pair, no saved IDs |
| rt_sigprocmask | Eight-byte mask limited to signals supported by Generic |

The BusyBox smoke test uses static musl. Success does not imply support
for all startup calls, interactive job control or other applets. The shell
pipeline uses blocking reads and waits. The kernel saves the syscall frame
and retries after a scheduler wakeup. A successful execve replaces argv
and envp with the supplied byte strings and sets AT_EXECFN separately.
The original Generic spawn path still supplies PATH=/bin by default.
