#!/usr/bin/env python3
"""Run only a disposable QEMU guest, never write physical disks."""
import argparse
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import sys
import time

root = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser()
parser.add_argument("--smoke", action="store_true")
parser.add_argument(
    "--gui-smoke",
    action="store_true",
    help="boot a normal GUI-enabled image and require the first userspace desktop frame",
)
parser.add_argument("--shell-smoke", action="store_true", help="test the normal serial shell")
parser.add_argument(
    "--expect-gui-fallback", action="store_true",
    help="disable VGA and require the GUI-enabled image to fall back to the serial shell",
)
parser.add_argument("--rootfs", action="store_true", help="use the persistent-root boot image")
parser.add_argument(
    "--expect-root", choices=("write", "recover", "fallback"),
    help="test persistent root or initramfs fallback in the serial shell",
)
parser.add_argument("--debug", action="store_true", help="wait for GDB on localhost:1234")
parser.add_argument(
    "--graphical",
    action="store_true",
    help="open the framebuffer console in a QEMU window",
)
parser.add_argument(
    "--iso",
    action="store_true",
    help="boot the hybrid ISO as a virtual optical disc",
)
parser.add_argument(
    "--bios",
    action="store_true",
    help="use legacy BIOS instead of UEFI (ISO mode only)",
)
parser.add_argument(
    "--storage",
    action="store_true",
    help="attach build/generic-storage.img as a persistent legacy virtio-blk disk",
)
parser.add_argument("--storage-image", type=Path, help="attach an explicit raw virtio-blk image")
parser.add_argument(
    "--expect-storage",
    choices=("fixture", "recovered", "fat32-write", "fat32-recover", "ext2-write", "ext2-recover", "ext4-write", "ext4-recover", "skipped"),
    help="assert that the guest used the requested storage fixture or skipped an unknown image",
)
args = parser.parse_args()

if args.smoke and args.debug:
    parser.error("--smoke and --debug are mutually exclusive")
if args.shell_smoke and any((args.smoke, args.debug, args.graphical, args.gui_smoke, args.iso)):
    parser.error("--shell-smoke uses a normal headless UEFI boot")
if args.expect_gui_fallback and (not args.shell_smoke or args.rootfs):
    parser.error("--expect-gui-fallback requires --shell-smoke with the normal GUI-enabled image")
if args.rootfs and any((args.smoke, args.debug, args.iso, args.gui_smoke, args.storage, args.expect_storage)):
    parser.error("--rootfs uses the separate normal UEFI image")
if args.expect_root and not (args.rootfs and args.shell_smoke):
    parser.error("--expect-root requires --rootfs and --shell-smoke")
if args.shell_smoke and (args.storage or args.storage_image) and not args.rootfs:
    parser.error("--shell-smoke accepts an extra storage image only for --rootfs")
if args.gui_smoke and (args.smoke or args.debug or args.graphical):
    parser.error("--gui-smoke cannot be combined with --smoke, --debug or --graphical")
if args.gui_smoke and (args.iso or args.bios or args.storage or args.storage_image):
    parser.error("--gui-smoke currently validates the normal UEFI disk image only")
if args.smoke and args.graphical:
    parser.error("--smoke and --graphical are mutually exclusive")
if args.bios and not args.iso:
    parser.error("--bios currently requires --iso")
if args.storage and args.storage_image:
    parser.error("--storage and --storage-image are mutually exclusive")
storage = args.storage_image
if args.storage:
    storage = root / "build" / "generic-storage.img"
elif args.rootfs and storage is None:
    storage = root / "build" / "generic-rootfs.img"
if args.expect_storage and storage is None:
    parser.error("--expect-storage requires a storage image")
if args.expect_storage and args.expect_storage.startswith(("fat32-", "ext2-", "ext4-")) and not args.smoke:
    parser.error("FAT32 and ext fixtures require --smoke")
if args.expect_storage and (args.graphical or args.debug):
    parser.error("--expect-storage uses a bounded headless boot")

qemu = shutil.which("qemu-system-x86_64")
if not qemu:
    sys.exit("qemu-system-x86_64 not found; install QEMU")

firmware = None
firmware_vars = None
if not args.bios:
    firmware = os.environ.get("OVMF_CODE")
    if not firmware:
        firmware = next(
            (
                str(p)
                for p in map(
                    Path,
                    [
                        "/usr/share/OVMF/OVMF_CODE_4M.fd",
                        "/usr/share/OVMF/OVMF_CODE.fd",
                        "/usr/share/edk2/x64/OVMF_CODE.fd",
                    ],
                )
                if p.is_file()
            ),
            None,
        )
    if not firmware or not Path(firmware).is_file():
        sys.exit("set OVMF_CODE to an OVMF firmware file")
    vars_override = os.environ.get("OVMF_VARS")
    if vars_override:
        firmware_vars = Path(vars_override)
        if not firmware_vars.is_file():
            sys.exit("set OVMF_VARS to a matching OVMF variables template")
    else:
        vars_name = "OVMF_VARS_4M.fd" if "4M" in Path(firmware).name else "OVMF_VARS.fd"
        sibling = Path(firmware).with_name(vars_name)
        if sibling.is_file():
            firmware_vars = sibling

mode = "smoke" if args.smoke else "debug" if args.debug else "release"
stem = "generic" if mode == "release" else f"generic-{mode}"
builder = "build-iso.sh" if args.iso else "build.sh"
image = root / "build" / (f"{stem}.iso" if args.iso else f"{stem}-uefi.img")
if args.rootfs:
    image = root / "build" / "generic-root-uefi.img"
    if not image.is_file():
        sys.exit("build the persistent-root boot image first: bash scripts/rootfs.sh boot")
elif not image.is_file():
    sys.exit(f"build the image first: bash scripts/{builder} {mode}")

cmd = [
    qemu,
    "-machine",
    "q35",
    "-accel",
    "tcg",
    "-cpu",
    "qemu64",
    "-m",
    "256M",
    "-smp",
    "1",
]

if firmware is not None:
    firmware_path = firmware.replace(",", ",,")
    cmd += ["-drive", f"if=pflash,unit=0,format=raw,readonly=on,file={firmware_path}"]
    if firmware_vars is not None:
        # Keep UEFI variables off the guest's data disk and leave the template untouched.
        vars_path = str(firmware_vars).replace(",", ",,")
        cmd += ["-drive", f"if=pflash,unit=1,format=raw,snapshot=on,file={vars_path}"]

if args.iso:
    cmd += ["-cdrom", str(image), "-boot", "d"]
else:
    boot_drive = f"format=raw,file={image}"
    if storage is not None:
        boot_drive += ",snapshot=on"
    cmd += ["-drive", boot_drive]

if storage is not None:
    if not storage.is_file():
        sys.exit(f"storage image not found: {storage}")
    storage_path = str(storage.resolve()).replace(",", ",,")
    cmd += [
        "-drive",
        f"id=generic-storage,if=none,format=raw,file={storage_path}",
        "-device",
        "virtio-blk-pci,drive=generic-storage,disable-modern=on",
    ]

cmd += [
    "-net",
    "none",
    "-serial",
    "stdio",
    "-monitor",
    "none",
    "-no-reboot",
]
if storage is None:
    cmd += ["-snapshot"]

if not args.graphical:
    cmd += ["-display", "none"]
if args.expect_gui_fallback:
    cmd += ["-vga", "none"]
if args.debug:
    cmd += ["-S", "-gdb", "tcp:127.0.0.1:1234"]

if args.shell_smoke:
    output = bytearray()
    position = 0
    deadline = time.monotonic() + 40
    log_name = "shell-smoke.log"
    if args.expect_gui_fallback:
        log_name = "gui-fallback-smoke.log"
    elif args.expect_root:
        log_name = f"root-{args.expect_root}.log"
    log_path = root / "build" / log_name
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as vm:
        try:
            with selectors.DefaultSelector() as watch:
                watch.register(vm.stdout, selectors.EVENT_READ)

                def expect(marker):
                    global position
                    while (found := output.find(marker, position)) < 0:
                        if not watch.select(max(0, deadline - time.monotonic())):
                            raise RuntimeError(f"timed out waiting for {marker!r}")
                        chunk = os.read(vm.stdout.fileno(), 4096)
                        if not chunk:
                            raise RuntimeError(f"QEMU exited while waiting for {marker!r}")
                        output.extend(chunk)
                        if b"GENERIC: PANIC" in output:
                            raise RuntimeError("guest reported a kernel panic")
                    position = found + len(marker)

                def command(line, marker):
                    vm.stdin.write(line + b"\r")
                    vm.stdin.flush()
                    expect(marker)

                if args.expect_root == "fallback":
                    expect(b"[warn] persistent root rejected:")
                    expect(b"[ok] VFS root=ramfs,")
                elif args.expect_root:
                    expect(b"[ok] VFS root=genericfs,")
                expect(b"GENERIC USER: init PID 1 started")
                if args.expect_gui_fallback:
                    expect(b"GENERIC USER: PID 1 launching graphical service")
                    expect(b"GENERIC GUI: display ABI unavailable")
                    expect(b"GENERIC USER: graphical service exited")
                expect(b"generic:/# ")
                if args.expect_root == "write":
                    command(b"write /etc/root-smoke persistent", b"generic:/# ")
                    command(b"cat /etc/root-smoke", b"persistentgeneric:/# ")
                    command(b"chmod 640 /etc/root-smoke", b"generic:/# ")
                    command(b"chown 411:422 /etc/root-smoke", b"generic:/# ")
                    command(b"stat /etc/root-smoke", b"uid=411 gid=422 mode=640\r\ngeneric:/# ")
                    command(b"write /tmp/root-smoke temporary", b"generic:/# ")
                elif args.expect_root == "recover":
                    command(b"cat /etc/root-smoke", b"persistentgeneric:/# ")
                    command(b"stat /etc/root-smoke", b"uid=411 gid=422 mode=640\r\ngeneric:/# ")
                    listing = position
                    command(b"ls /tmp", b"generic:/# ")
                    if b"root-smoke" in output[listing:position]:
                        raise RuntimeError("tmpfs retained a file across reboot")
                command(b"mkdir /tmp/foundation", b"generic:/# ")
                command(b"cd /tmp/foundation", b"generic:/tmp/foundation# ")
                command(b"write state.txt first", b"generic:/tmp/foundation# ")
                command(b"append state.txt -round", b"generic:/tmp/foundation# ")
                command(b"ls", b"state.txt\r\ngeneric:/tmp/foundation# ")
                command(b"cat state.txt", b"first-roundgeneric:/tmp/foundation# ")
                command(b"exec /bin/sh", b"GENERIC USER: shell ready")
                expect(b"generic:/# ")
                command(b"exit", b"GENERIC USER: shell ready")
                if b"GENERIC: PANIC" in output or b"GENERIC USER: shell panic" in output:
                    raise RuntimeError("guest reported a panic")
        except RuntimeError as error:
            sys.exit(f"Shell smoke FAILED: {error}; see build/{log_path.name}")
        finally:
            vm.terminate()
            vm.wait(timeout=5)
            log_path.write_bytes(output)

    if args.expect_gui_fallback:
        print("GUI fallback smoke PASSED: PID 1 started the serial shell after GUI exit")
    elif args.expect_root:
        print(f"Persistent-root smoke PASSED ({args.expect_root})")
    else:
        print("Shell smoke PASSED: PID 1 started and restarted the userspace shell")
    sys.exit(0)

if args.gui_smoke:
    try:
        result = subprocess.run(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=20,
        )
        output = result.stdout
        code = result.returncode
    except subprocess.TimeoutExpired as exc:
        output = exc.stdout or b""
        code = None

    log_path = root / "build" / "gui-smoke.log"
    log_path.write_bytes(output)
    sys.stdout.buffer.write(output)

    required = [
        b"GENERIC USER: init PID 1 started",
        b"GENERIC USER: PID 1 launching graphical service",
        b"GENERIC GUI: userspace display server starting",
        b"GENERIC GUI: desktop presented; input loop active",
    ]
    positions = [output.find(marker) for marker in required]
    if (
        -1 in positions
        or positions != sorted(positions)
        or b"GENERIC: PANIC" in output
        or b"GENERIC GUI: panic" in output
    ):
        sys.exit(
            f"GUI smoke FAILED (QEMU exit={code}); see build/{log_path.name}"
        )
    print("GUI smoke PASSED: ring3 display server presented the first desktop frame")
    sys.exit(0)

if not args.smoke and args.expect_storage is None:
    sys.exit(subprocess.call(cmd))

if args.smoke:
    cmd += ["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"]
try:
    result = subprocess.run(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=60 if args.smoke else 12,
    )
    output = result.stdout
    code = result.returncode
except subprocess.TimeoutExpired as exc:
    output = exc.stdout or b""
    code = None

if not args.smoke:
    log_name = "normal-storage.log"
elif args.iso and args.bios:
    log_name = "smoke-iso-bios.log"
elif args.iso:
    log_name = "smoke-iso-uefi.log"
elif storage is not None:
    log_name = "smoke-storage.log"
else:
    log_name = "smoke.log"

(root / "build" / log_name).write_bytes(output)
sys.stdout.buffer.write(output)
if args.expect_storage == "skipped":
    if b"[warn] storage skipped:" not in output or b" mounted at /mnt:" in output:
        sys.exit(f"unknown storage was not skipped; see build/{log_name}")
elif args.expect_storage in ("fat32-write", "fat32-recover", "ext2-write", "ext2-recover", "ext4-write", "ext4-recover"):
    filesystem, operation = args.expect_storage.split("-")
    label = "FAT32" if filesystem == "fat32" else "ext2"
    action = "written" if operation == "write" else "recovered"
    marker = f"GENERIC UAPI: {label} changes {action}".encode()
    if f"[ok] {filesystem} mounted at /mnt:".encode() not in output or marker not in output:
        sys.exit(f"{label} storage smoke FAILED; see build/{log_name}")
elif args.expect_storage in ("fixture", "recovered"):
    if b"[ok] GenericFS read the storage fixture" not in output:
        sys.exit(f"storage fixture was not read; see build/{log_name}")
    recovered = b"GENERIC UAPI: recovered the storage marker" in output
    written = b"GENERIC UAPI: wrote the storage marker" in output
    if not recovered and (args.expect_storage == "recovered" or not written):
        sys.exit(f"userspace storage persistence smoke FAILED; see build/{log_name}")

if not args.smoke:
    if code is not None or b"GENERIC: READY" not in output or b"GENERIC: PANIC" in output:
        sys.exit(f"normal storage boot FAILED (QEMU exit={code}); see build/{log_name}")
    print("Normal storage boot PASSED")
    sys.exit(0)

if code != 33 or b"GENERIC: READY" not in output or b"GENERIC: PANIC" in output:
    sys.exit(f"smoke FAILED (QEMU exit={code}); see build/{log_name}")
if b"[ok] Generic-owned CR3 " not in output:
    sys.exit(f"page-table ownership smoke FAILED; see build/{log_name}")
if b"[ok] interrupt event loop + PIT timer 100 Hz" not in output:
    sys.exit(f"interrupt/timer smoke FAILED; see build/{log_name}")
if b"[ok] scheduler context switch:" not in output:
    sys.exit(f"scheduler smoke FAILED; see build/{log_name}")
if b"[ok] process address space:" not in output or b"private page-table tree" not in output:
    sys.exit(f"process CR3 isolation smoke FAILED; see build/{log_name}")
if b"[ok] userspace scheduler task:" not in output or b"ready->running->exited" not in output:
    sys.exit(f"userspace scheduler integration smoke FAILED; see build/{log_name}")
if b"GENERIC USER: /bin/init via validated write syscall" not in output:
    sys.exit(f"userspace pointer/write syscall smoke FAILED; see build/{log_name}")
if b"[ok] userspace ELF /bin/init:" not in output or b"CPL3" not in output:
    sys.exit(f"userspace ELF/ring3 smoke FAILED; see build/{log_name}")
if b"[ok] user exceptions isolated:" not in output:
    sys.exit(f"user exception isolation smoke FAILED; see build/{log_name}")
if b"[ok] process released user pages and page tables" not in output:
    sys.exit(f"process memory reclamation smoke FAILED; see build/{log_name}")
if b"[ok] timer preempted ring 3 and preserved registers and SSE" not in output:
    sys.exit(f"user preemption smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: descriptors and credentials verified" not in output:
    sys.exit(f"descriptor and credentials smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: virtual filesystems verified" not in output:
    sys.exit(f"virtual filesystems smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: demand paging and VMA permissions verified" not in output:
    sys.exit(f"virtual memory smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: pipe and termination signal verified" not in output:
    sys.exit(f"pipe and process signal smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: fork and copy-on-write verified" not in output:
    sys.exit(f"fork and copy-on-write smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: file-backed and shared memory verified" not in output:
    sys.exit(f"file-backed and shared memory smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: inode permissions and pathname search verified" not in output:
    sys.exit(f"inode permissions smoke FAILED; see build/{log_name}")
if b"LINUX ABI: static ELF write verified" not in output or b"GENERIC UAPI: Linux child reaped" not in output:
    sys.exit(f"Linux ELF smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: native threads, TLS and futex verified" not in output:
    sys.exit(f"native threads, TLS and futex smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: signal masks and safe handler return verified" not in output:
    sys.exit(f"signal handling smoke FAILED; see build/{log_name}")
if b"GENERIC UAPI: blocking pipe wakeups verified" not in output:
    sys.exit(f"blocking pipe smoke FAILED; see build/{log_name}")
if b"[ok] framebuffer console smoke" not in output:
    sys.exit(f"framebuffer console smoke FAILED; see build/{log_name}")
if storage is not None and args.expect_storage is None:
    mounts = (b"[ok] GenericFS mounted at /mnt:", b"[ok] fat32 mounted at /mnt:", b"[ok] ext2 mounted at /mnt:", b"[ok] ext4 mounted at /mnt:")
    if not any(marker in output for marker in mounts):
        sys.exit(f"storage smoke FAILED; see build/{log_name}")

if args.iso:
    firmware_name = "BIOS" if args.bios else "UEFI"
    print(
        f"smoke PASSED from hybrid ISO ({firmware_name}): "
        "boot, APIC/timer, scheduler, isolated userspace ELF/ring3, framebuffer console, physical RAM and breakpoint"
    )
elif storage is not None:
    print("smoke PASSED with APIC/timer, scheduler, isolated userspace ELF/ring3, framebuffer console and persistent virtio-blk storage")
else:
    print("smoke PASSED from disk: boot, APIC/timer, scheduler, isolated userspace ELF/ring3, framebuffer console, physical RAM and breakpoint")
