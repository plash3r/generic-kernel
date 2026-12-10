#![no_std]
#![no_main]

use generic_system::*;

core::arch::global_asm!(".global _start", "_start:", "call generic_main", "ud2",);

#[no_mangle]
extern "C" fn generic_main() -> ! {
    print(b"GENERIC USER: init PID 1 started\n");
    let graphical_service = b"/bin/generic-gui";
    if path_call(SYS_KIND, graphical_service, 0) == 1 {
        call(SYS_INPUT_FLUSH, 0, 0, 0);
        print(b"GENERIC USER: PID 1 launching graphical service\n");
        if wait_for_service(graphical_service).is_some() {
            print(b"GENERIC USER: graphical service exited\n");
        }
    }
    loop {
        if wait_for_service(b"/bin/sh").is_none() {
            print(b"GENERIC USER: failed to start shell\n");
            exit(1);
        }
        // Avoid restarting a broken service continuously.
        let restart = call(SYS_TICKS, 0, 0, 0).saturating_add(100);
        while call(SYS_TICKS, 0, 0, 0) < restart {
            pause();
        }
    }
}

fn wait_for_service(image: &[u8]) -> Option<u64> {
    let service = path_call(SYS_SPAWN, image, 0);
    if is_error(service) {
        return None;
    }
    loop {
        let mut status = 0u64;
        let child = call(SYS_WAIT, 0, &mut status as *mut u64 as u64, WAIT_BLOCKING);
        if child == service {
            return Some(status);
        }
        if is_error(child) {
            return None;
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    print(b"GENERIC USER: init panic\n");
    exit(1);
}
