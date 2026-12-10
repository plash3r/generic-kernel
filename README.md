# Generic OS — kernel

This repository contains the kernel of Generic OS.

The primary hardware target is x86_64. Generic supports both legacy BIOS and
UEFI boot paths for the VirtualBox/QEMU ISO. The repository also contains an
experimental x128 reference architecture that can execute Generic's bootstrap
in a deterministic emulator.

Generic is intentionally its own kernel. Upstream Linux is used as a design
reference for subsystem boundaries and proven kernel architecture, while
Generic keeps a smaller Rust-first implementation. See docs/LINUX_REFERENCE.md.

## Working now

The x86_64 path provides a no_std Rust kernel with:

- BIOS and UEFI loading;
- COM1 diagnostics;
- GDT/TSS/IDT and selected exception handlers;
- permanent physical-memory management with page allocation, free and
  coalescing;
- Generic-owned four-level page tables and CR3, with supervisor write protection;
- x86_64 page-table mapping for kernel-owned virtual ranges;
- a mapped 2 MiB kernel heap that is writable, non-executable and surrounded by
  unmapped guard pages;
- heap allocation/deallocation smoke validation;
- ACPI RSDT/XSDT/MADT discovery with Generic-owned xAPIC/IOAPIC MMIO mappings;
- interrupt-routed PIT 100 Hz system timer;
- single-CPU round-robin scheduling with ring-3 timer preemption, private
  address spaces and per-task kernel stacks;
- a versioned native syscall ABI with process spawning, image replacement,
  child reaping, dynamic descriptors, UID/GID, pipes and termination signals;
- anonymous demand paging with `mmap`, `munmap`, `mprotect` and `brk`;
- long-lived userspace PID 1 with supervised GUI and serial shell;
- Generic GUI ABI v1: validated display info/copyout, XRGB8888 full-frame
  presentation and normalized keyboard/mouse input packets;
- optional freestanding `/bin/generic-gui` from `plash3r/generic-gui`, launched
  in its own private CR3 as the graphical shell on normal builds;
- interrupt-driven PS/2 keyboard and mouse event queues with wheel detection;
- bootloader-provided GIR1 ramdisk, VFS mount routing and independent tmpfs,
  devfs, procfs and sysfs mounts;
- legacy virtio-blk, bounded GPT/MBR partitions and GenericFS v2 with
  inode ownership, access modes and an opt-in persistent root;
- an emergency serial console and a diagnostic-only framebuffer console with
  runtime font configuration and the Recontrol ABI probe;
- hybrid ISO and disk boot smoke tests.

A successful memory bring-up includes diagnostics similar to:

    [ok] physical frames ..., allocate/free/coalesce
    [ok] PMM ... MiB managed in ... regions, ... MiB free
    [ok] kernel heap 2048 KiB @ 0x444400000000, 512 pages, RW+NX, guard pages
    [ok] xAPIC id=... + ... IOAPIC(s), IRQ0/1/12 routed
    [ok] interrupt event loop + PIT timer 100 Hz (... ticks)
    [ok] scheduler context switch: ... switches, ... task(s)
    [ok] process address space: kernel CR3=..., pid1 CR3=..., private page-table tree
    [ok] userspace scheduler task: pid=1 task=... ready->running->exited
    GENERIC USER: /bin/init via validated write syscall
    [ok] userspace ELF /bin/init: entry=0x400000, CPL3, exit=...
    [ok] framebuffer console smoke

## Build a VirtualBox ISO

On Ubuntu / WSL2 install:

    sudo apt-get install build-essential clang lld pkg-config qemu-system-x86 ovmf python3 xorriso nasm

For a GUI-enabled build, clone the GUI repository beside the kernel:

    git clone https://github.com/plash3r/generic-gui ../generic-gui

Then build:

    bash scripts/build-iso.sh

The build script compiles `generic-gui-user` automatically and adds it to the
initramfs as `/bin/generic-gui`. If the GUI checkout is absent, Generic falls
back to the framebuffer kernel console.

The result is:

    build/generic.iso

This ISO has two El Torito boot entries:

- legacy BIOS, through a small Generic CD chainloader that enters the existing
  BIOS boot path;
- UEFI, using the Generic EFI System Partition.

That means the same ISO is intended to boot in VirtualBox whether EFI is
enabled or disabled.

You can test both firmware paths in QEMU:

    python3 scripts/run.py --iso --graphical
    python3 scripts/run.py --iso --bios --graphical

For a headless integration check that requires the ring 3 GUI to present its
first desktop frame:

    python3 scripts/run.py --gui-smoke

CI boots the smoke ISO in both UEFI and legacy BIOS modes and also performs this
GUI bridge check on the normal UEFI disk image.

## VirtualBox

Create an x86_64 VM with one CPU and at least 256 MiB of RAM. A virtual hard
disk is not required for the current live console.

Attach:

    build/generic.iso

to the VM's optical drive and start it. EFI may be enabled or disabled. A GUI-enabled image uses the VM display. The text shell uses COM1.

Do not use the older build/generic-uefi.iso from an earlier revision; that
image was UEFI-only.

## Kernel settings and control

In the debug framebuffer fallback, the kernel console exposes:

    kernel help
    kernel status
    kernel diagnostics
    kernel memory
    kernel tasks
    kernel processes
    kernel video
    kernel font list
    kernel font set noto20
    kernel font load /mnt/fonts/custom.psf
    kernel mounts
    kernel reboot
    kernel halt

Older top-level system commands remain compatibility aliases, but new
kernel-facing controls are added below `KERNEL`. See `docs/KERNEL_COMMAND.md`.

## Persistent storage

Create a persistent data image:

    bash scripts/storage.sh create

Then boot Generic with the image attached through virtio-blk:

    python3 scripts/run.py --storage --graphical

Files under `/mnt` survive reboot. See `docs/STORAGE.md` for the on-disk
format, explicit formatting commands and the CI storage test.

## UEFI disk image

The original UEFI disk image path remains available:

    bash scripts/build.sh
    python3 scripts/run.py --graphical

It produces build/generic-uefi.img.

## Build and run x128

    bash scripts/x128.sh build
    bash scripts/x128.sh smoke

The encoded image is build/generic-x128.img.

## Userspace boot

The release image starts `/bin/init` as PID 1. Init starts Generic GUI when
packaged and otherwise runs the serial shell. Set `GENERIC_GUI=off` when
building a text-only image from a workspace that also contains Generic GUI.
Run `python3 scripts/run.py --shell-smoke` to test shell commands and restart.
See [Generic userspace ABI](docs/USERSPACE.md) for the interface.

## Component builds

`bash scripts/build-kernel.sh release` builds the kernel ELF independently.
`bash scripts/build-userspace.sh release` packages userspace in a GIR1 ramdisk.
The disk and ISO scripts combine both artifacts. The available modes are
`release` (also `normal`), `debug` with symbols and `smoke` with boot probes.
Build the debug image before starting QEMU with `python3 scripts/run.py --debug`.

## Recontrol regeneration

Use an installed compiler:

    bash scripts/recontrol.sh

Or point at a checkout:

    RECONTROL_ROOT=../recontrol-lang bash scripts/recontrol.sh

Or at a specific compiler executable:

    RCL=/path/to/rcl bash scripts/recontrol.sh

CI pins the Recontrol revision recorded in userspace/recontrol/REVISION and
checks that the generated LLVM IR is reproducible.

## Project layout

- `arch/x86_64/` and `arch/x128/` contain the optical boot helper and the x128 reference bootstrap.
- `kernel/src/arch/` contains CPU, interrupt, and page-table mechanics. `mm/`, `sched/`, and `process/` own memory policy, scheduling, and process lifetime.
- `kernel/src/security/`, `syscall/`, `ipc/`, and `fs/` contain credential policy, native syscall dispatch, pipes, and the filesystem namespace.
- `kernel/src/drivers/` groups the block, graphics, and input drivers. The USB, audio, network, and Linux compatibility directories reserve space for those subsystems.
- `crates/kernel-core/` holds reusable kernel code. `crates/generic-uapi/` defines the native userspace ABI.
- `userspace/` contains the init and shell sources and pinned external integration revisions. `initramfs/` contains the base GIR1 payload.
- `tests/` contains assembly boot probes and partition fixtures. Host unit tests live beside the Rust code they exercise.
- `tools/`, `scripts/`, and `docs/` contain host utilities, build and emulator entry points, and project documentation.

## Current boundary

Generic now has executable boot paths, a permanent PMM and an early protected
kernel heap, but it is not yet a complete general-purpose desktop/server OS.

Generic now deep-copies the loader page-table tree into PMM-owned frames before
mapping its heap. See docs/MEMORY.md for the handoff contract and tests.
The protected-memory stage still needs full kernel-section W^X enforcement and
richer fault coverage. Graphical-shell development now lives in the separate `plash3r/generic-gui`
repository. The kernel keeps framebuffer, input, timer and future userspace/IPC
mechanisms, but not the desktop/window manager itself. The next kernel stages
harden the scheduler with IRQ preemption/SMP and extend the scheduler-owned
userspace path from the bootstrap init task to general multi-process execution.
Then expand the validated pointer/FD foundation into VFS syscalls and process
teardown, followed
by IPC/shared memory,
production-grade storage drivers/filesystem recovery, USB HID and networking.
