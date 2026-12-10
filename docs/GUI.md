# Generic GUI userspace bridge

The Generic desktop, compositor and window manager live in the separate
`plash3r/generic-gui` repository. The kernel only provides privileged display,
input, process and memory mechanisms.

## ABI v1

The bridge uses the following ring 3 syscalls.

    3  display_info(user_ptr, size)
    4  display_present(xrgb8888_ptr, bytes)
    5  input_poll(user_ptr, size)
   47  input_flush()

`display_info` copies a fixed 32-byte structure to a validated writable
userspace buffer. The source format for presentation is XRGB8888.

`display_present` validates the complete userspace backbuffer range and then
converts/blits it into the boot framebuffer. The framebuffer MMIO mapping is
never made user-accessible.

`input_poll` copies a normalized 24-byte keyboard or mouse packet to userspace.
The GUI adapter converts those packets into `generic-gui-core::InputEvent`.
`input_flush` lets a privileged session launcher discard queued keyboard and
mouse events before the session starts.

This full-frame, polling transport is deliberately simple. The next transport
stage is shared-memory surfaces, dirty rectangles and blocking event waits.

## Boot integration

A normal build automatically looks for `generic-gui` beside this repository or
at `.deps/generic-gui`. It builds `generic-gui-user`, packages the ELF into
initramfs as `/bin/generic-gui`. Userspace PID 1 detects the installed GUI,
flushes queued input and launches it in a private address space. PID 1 starts
the serial shell when the GUI is absent or exits.
A build can explicitly omit the GUI with `GENERIC_GUI=off`.
