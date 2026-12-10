# Kernel foundation audit

Base revision `ccdec261dfe5b91adc4706cb8fcecab168bb602c`. The branch targets
single-CPU QEMU on x86_64. The x128 reference image remains independently tested.

## Findings and changes

| Boundary | Finding | Change |
| --- | --- | --- |
| Boot and storage | Mounting could format an unrecognized device, and a production boot wrote a persistence probe. | Mounting reads metadata. Formatting is an explicit host command for regular files. Smoke-only userspace writes to a tagged fixture. GPT and MBR partition views enforce sector bounds. |
| GenericFS v1 | Growth could clear the old extent before copying its contents. Metadata did not reject overlapping extents. | Growth extends the existing extent or copies to a disjoint one before publishing the inode. Regression tests cover relocation and write failure. Mount validates live data bounds and overlap. |
| VirtIO DMA | Probe error paths leaked frames and a timed-out queue could reuse request buffers before a prior DMA completed. | Own DMA allocations, fail a timed-out queue, and reclaim memory only after reset is acknowledged. |
| Process resources | Process pages, page tables and kernel stacks survived ordinary exits. | Address-space ownership unwinds failed image loads. Exit switches to the kernel CR3 before cleanup, and a successor task reclaims the old kernel stack. |
| Trap boundary | Invalid opcode, divide and page exceptions could panic the kernel from ring 3. | Separate user and kernel exceptions. Failed user accesses return a termination status, and valid anonymous page faults can populate a VMA. |
| Boot policy | The kernel built userspace, launched the GUI directly and owned the interactive command parser. | The image combines independently produced ELF and GIR1 artifacts. PID 1 supervises GUI and the COM1 shell. Kernel console facilities remain available for recovery and debugging. |

## Validation

- Pinned nightly Rust host tests for ELF, VFS, GenericFS, page tables, physical
  memory, GPT/MBR and VM ranges. Python and shell build entry points are checked.
- Headless QEMU smoke for x86_64 UEFI disk, UEFI ISO, BIOS ISO, normal serial
  shell, pinned Generic GUI, raw GenericFS persistence and GPT/MBR fixtures.
  The serial smoke exercises file operations and PID 1 service restart.
- The smoke userspace program exercises shared FD offsets, UID/GID privilege
  drop, blocking pipe and child-exit wakeups, signal delivery and safe handler return, anonymous demand paging, VM rights, file-backed and shared mappings,
  and virtual filesystem reads. Separate probes exercise fault isolation,
  resource reclamation, native fork with Copy-on-Write and preemption of a
  user workload that never yields. The userspace probe also covers thread
  preemption, TLS, join, bounded futex wakeups, interruption by signals
  and thread-group exit on a syscall or fatal user exception.
- Blank and foreign writable images are compared by SHA-256 before and after
  normal boot. Recontrol IR regeneration agrees with the checked-in IR, and
  the x128 reference smoke passes.

## Remaining work

Implement synchronous fault handlers, shared and timed futex waits, and named IPC endpoints.
Extend inode permissions with supplementary groups and sticky directories.
Implement descriptor unlink semantics, ext2, FAT32 and ext4 read/write
and JBD2 replay. Expand GenericFS capacity and recovery. The existing native UAPI still needs a separate
Linux x86_64 entry and ELF personality, including the Linux startup stack,
Linux TLS setup and an interpreter path for dynamic applications.
