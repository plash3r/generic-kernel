# Generic OS roadmap

1. Bootstrap — working now: BIOS/UEFI to x86_64 ELF, serial diagnostics,
   GDT/TSS/IDT, framebuffer console, PS/2 input, freestanding Recontrol ABI,
   hybrid ISO boot tests and x128 reference smoke.
2. Protected memory — in progress: permanent range-based PMM with free/coalesce,
   active x86_64 page-table mapper, RW+NX kernel heap and unmapped guard pages
   are working. Generic now owns the entire four-level table tree and CR3, with
   CR0.WP enabled and rollback tests for failed table cloning. Remaining:
   kernel-section W^X hardening, richer page-fault diagnostics and allocator
   stress tests.
3. Interrupts and time — working now: ACPI/MADT discovery, xAPIC/IOAPIC
   routing, IRQ-driven PS/2 keyboard/mouse input, a 100 Hz PIT system timer and
   monotonic tick/millisecond clock. Remaining: LAPIC/TSC timer calibration,
   richer clock sources and SMP interrupt routing.
4. Tasks and processes — single-CPU round-robin preempts user threads on PIT
   ticks. Threads have separate kernel stacks, TLS and signal masks. The native
   ABI supports join, group exit and process-private futexes. Kernel stacks
   and private CR3 roots are reclaimed after exit. SMP and extended CPU state
   remain future work.
5. Userspace — PID 1 supervises and reaps services, including the serial shell
   and optional Generic GUI. The native ABI has image replacement, dynamic
   descriptors, UID/GID, pipes, termination signals, anonymous VMA memory and fork/COW.
   Private file-backed and anonymous shared mappings are in place. Remaining:
   synchronous fault handlers, named IPC endpoints and Linux ELF/ABI integration.
6. Recontrol userspace runtime: no_std Generic runtime, stable syscall ABI,
   process exit, byte/string output, allocation and panic path.
7. Storage — GenericFS v2 stores inode ownership and access modes and can mount
   v1 volumes. GPT/MBR partition views, an explicit formatter, opt-in persistent
   root and tmpfs/devfs/procfs/sysfs are in place. FAT32 data volumes support
   reads, writes and VFAT names. Classic ext2 data volumes support sparse files,
   ownership and read/write operations. Experimental ext4 volumes support
   inline extents and bounded multi-transaction JBD2 replay. External extent trees,
   metadata checksums, 64-bit group descriptors, JBD2 revokes and checksums,
   GenericFS scaling, page cache/writeback and more block transports remain
   future work.
8. User environment: shell, utilities, IPC and system services.
9. Networking and hardware qualification: PCI, virtio-net, real devices,
   fuzzing and security review.
10. Native x128 port: define trap/privilege/MMU/atomic contracts, add a compiler
    backend and replace the reference bootstrap with a full Generic kernel build.

Every stage must end with an observable, reproducible acceptance test.
The x128 target remains experimental until its ABI and toolchain are stable.

Generic follows Linux where the architecture is proven useful: generic policy
is kept separate from architecture-specific mechanism, early boot state is
transitioned into long-lived subsystems, and each subsystem exposes narrow
interfaces. Generic deliberately does not inherit Linux compatibility layers
that are not required by its own design.

Graphical-shell and compositor development is maintained separately in
`plash3r/generic-gui`. ABI v1 now connects that repository through validated
display and input syscalls without exposing framebuffer MMIO to ring 3. The
next GUI/kernel boundary work is shared-memory surfaces, IPC and blocking event
delivery.
