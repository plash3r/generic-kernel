# Generic OS roadmap

**Next compatibility target** — support Linux private futex wait and wake
with a userspace test for blocking, value mismatch and wakeup.
Generic runs dynamic BusyBox and a Linux test program linked against
musl and the original zlib from Alpine minirootfs 3.22.8.
Alpine is the first integration target. Full ext4, SMP and native x128 are independent milestones. The numbered areas below track
subsystems. The [Acinity milestones](#acinity-milestones) define delivery order.

## Kernel workstreams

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
   synchronous fault handlers, named IPC endpoints and wider Linux ABI coverage.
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

## Acinity milestones

All milestones below are planned. Acinity Linux uses Linux and Acinity
Generic uses the independent Rust Generic kernel. Both distributions should
share package recipes, system tools and desktop integration. Keep the native
Generic ABI and optional Generic GUI working throughout.

For each milestone, record the upstream artifact version and hash, test
commands, QEMU configuration and logs in [validation](VALIDATION.md).
Run native boot and userspace regression tests alongside compatibility tests.
Track failures by binary, ABI and missing behavior.

### 1. Linux ELF and BusyBox

- **Acceptance test passed** in QEMU with unmodified Alpine x86_64
  busybox-static 1.37.0-r21. The shell runs
  `busybox sh -c 'echo generic | busybox cat'` with PATH=/bin, prints
  `generic` and exits successfully. Process count, scheduler task count
  and free physical memory return to baseline.
- Reproduce with `bash tests/busybox_smoke.sh`. Keep the independent static
  ELF probe in regular smoke builds. See [ABI limits](USERSPACE.md#linux-x86-64-preview).
  Full SIGCHLD handling and interactive job control remain open.

### 2. Alpine Linux root filesystem

- PT_INTERP, musl startup, TLS and read-only RELRO work for the dynamic
  test program. Reproduce with `bash tests/musl_smoke.sh`.
- Dynamic BusyBox runs in the Generic console ISO. The initramfs imports
  only BusyBox, musl and /etc/alpine-release. Generic init remains PID 1.
  Build with `bash scripts/build-alpine-iso.sh` and check with
  `python3 tests/alpine_iso.py`. Full rootfs boot remains open.
- Private file mappings with offsets and MAP_FIXED work for Alpine zlib.
  Run `bash tests/shared_library_smoke.sh`. The archive keeps the original
  /usr/lib/libz.so.1 symlink and its relative target libz.so.1.3.2.
  Generic checks traversal rights and limits a lookup to 40 links.
- Extend coverage to Linux futexes, permissions,
  terminals and Linux views of procfs, sysfs and devfs. Bring up virtio-net,
  TCP/IP and sockets. Configure DNS, certificates and time in userspace.
- Import an Alpine rootfs into a test image with a separate Generic boot
  image. Test a shell first, then Alpine init and OpenRC. Keep disk formatting
  explicit. Installer ISO compatibility is a separate goal.
- **Pass** when Generic boots Alpine userspace, OpenRC starts a service,
  `apk update` verifies a signed repository and `apk add bash` installs a
  working shell that still runs after reboot.

### 3. Shared Acinity package manager

Develop this userspace tool in parallel on Acinity Linux. Support signed
indexes, dependencies, file ownership, upgrades, removal and rollback.
Identify packages by architecture, ABI and runtime requirements. Share
binaries only after testing on both systems. Keep package ownership separate
from apk during Alpine testing.

**Pass** when both distributions install and upgrade a package with a
dependency, reject a tampered update, recover from an interrupted upgrade
and remove the package without deleting another package's files.

### 4. First Linux desktop

- Provide Unix sockets, shared memory, event polling, virtual terminals,
  evdev and the display interfaces required by Xorg. Package D-Bus, Mesa
  software rendering, Xorg and XFCE in userspace.
- **Pass** when an unprivileged user can sign in to XFCE in QEMU, type in
  a terminal, open a file with the mouse and log out cleanly.

### 5. More distributions and accelerated desktops

- Test glibc and Debian minimal, then Arch. Track systemd, udev, netlink,
  capabilities, namespaces, cgroups v2 and Linux filesystem interfaces
  against each distribution's requirements.
- Develop DRM/KMS, virtio-gpu, input and audio drivers. Integrate Wayland,
  Mesa, PipeWire, KDE Plasma and GNOME in userspace.
- **Pass separately** for each rootfs after boot, service startup and a
  package upgrade. Qualify each desktop with a Wayland session, input,
  audio playback and a rendering test that reports the active GPU driver.

### 6. Windows applications through Wine

Start ABI probes during milestone 1. Target Wine through the Linux ABI on
Generic and test the same application set on Acinity Linux.

- **Kernel** — test address reservations, MAP_FIXED_NOREPLACE, exception
  delivery, TLS, futex_waitv, eventfd, epoll, memfd and high-resolution
  timers. Evaluate WoW64 before committing to a 32-bit Linux ABI. Add an
  opt-in executable format dispatcher with trusted interpreter registration,
  recursion limits and no privilege gain. Keep Win32 policy in userspace.
- **Distribution** — package Wine and an Acinity launcher for PE executables
  and MSI installers. Integrate file associations, per-application prefixes,
  menu entries and uninstall. Use separate sandbox controls for filesystem,
  network and device access. Wine prefixes alone provide no security boundary.
- **Pass** when a console EXE returns its expected status, an MSI installs a
  GUI test application, the desktop launches it and removal cleans up its
  menu entry. Verify denied file and network access in the sandbox.

### 7. Vulkan and Proton

Package Proton, DXVK and VKD3D-Proton after Vulkan works. Evaluate NTSync
against measured synchronization bottlenecks. **Pass** when pinned Direct3D
11 and 12 samples render expected frames through Vulkan and a selected game
passes launch, input, audio and save/reload checks. Publish per-title results.
Windows kernel drivers and anti-cheat compatibility remain outside this target.
