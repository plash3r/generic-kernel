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

Each scheduled process owns a private CR3 and user mappings. Timer
interrupts save general registers, the hardware frame and x87/SSE state.
The scheduler switches with the kernel address space active. The current
single-CPU implementation uses the baseline FXSAVE format. Unhandled user
exceptions end the process and report a signal-style wait status.

During a normal boot, `/bin/init` is PID 1. It starts `/bin/generic-gui` when
available and starts the serial `/bin/sh` when the graphical service is
absent or exits. It reaps descendants and restarts the shell after exit.
The emergency COM1 console handles init startup or exit failures. The debug
image additionally provides the legacy framebuffer diagnostics as an init
failure fallback.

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
`sigmask` operates on bits numbered from signal minus one. `SIGKILL` remains
unmaskable. A custom handler receives the signal number as its first argument.
It returns through the supplied userspace restorer, which invokes
`sigreturn`; the saved CPU context remains in the kernel. A second handled
signal stays pending until the current handler returns.

UID/GID changes from root are supported, and device controls and filesystem
mutation are restricted. Per-inode access modes, user threads, synchronous
fault handlers, a Linux stack/ELF personality and extended CPU state remain
future work.
