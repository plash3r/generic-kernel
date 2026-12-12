"""Boot the Alpine demo ISO and check real BusyBox output over COM1."""
import os
from pathlib import Path
import select
import subprocess
import time

iso = Path(__file__).resolve().parents[1] / "build/generic-alpine.iso"
cmd = [
    "qemu-system-x86_64", "-machine", "q35", "-accel", "tcg", "-cpu", "qemu64",
    "-smp", "1", "-m", "256M", "-display", "none", "-monitor", "none",
    "-serial", "stdio", "-no-reboot", "-boot", "d", "-cdrom", str(iso),
]
code = os.environ.get("OVMF_CODE")
if code:
    variables = os.environ.get("OVMF_VARS", code.replace("CODE", "VARS"))
    cmd += ["-drive", f"if=pflash,unit=0,format=raw,readonly=on,file={code}",
            "-drive", f"if=pflash,unit=1,format=raw,snapshot=on,file={variables}"]

expected = [
    b"GENERIC USER: init PID 1 started", b"BusyBox v1.37.0 ",
    b"\nGeneric 0.1.0 x86_64\n", b"\nGeneric Kernel 0.1.0 x86_64\n",
    b"\n3.22.8\n", b"Name:\t/bin/busybox\nState:\tRunning\n",
    b"ash echo generic | busybox cat\ngeneric\n",
    b"Use busybox <applet> or ash <command> to run Linux programs.\ngeneric:/# ",
]
with subprocess.Popen(cmd, stdout=subprocess.PIPE, stdin=subprocess.PIPE) as vm:
    try:
        log = b""
        deadline = time.monotonic() + 120
        while not log.endswith(expected[-1]):
            if time.monotonic() >= deadline or vm.poll() is not None:
                raise RuntimeError(f"boot failed: {log[-1500:]!r}")
            if select.select([vm.stdout], [], [], 1)[0]:
                log += os.read(vm.stdout.fileno(), 4096).replace(b"\r", b"")
        for marker in expected:
            if marker not in log:
                raise RuntimeError(f"missing {marker!r}: {log[-1500:]!r}")
            log = log.split(marker, 1)[1]
        print("PASS: dynamic Alpine BusyBox on Generic", "UEFI" if code else "BIOS")
    finally:
        vm.kill()
