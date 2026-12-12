#![no_std]
#![no_main]
#![feature(abi_x86_interrupt)]
#![feature(alloc_error_handler)]
#![feature(allocator_api)]
#![deny(unsafe_op_in_unsafe_fn)]

extern crate alloc;

mod arch;
mod compat;
mod drivers;
#[cfg(not(feature = "smoke"))]
mod emergency;
mod fs;
mod ipc;
mod mm;
mod process;
#[cfg(feature = "diagnostics")]
mod recontrol;
mod sched;
mod security;
#[cfg(all(feature = "diagnostics", not(feature = "smoke")))]
mod shell;
mod syscall;

use bootloader_api::{config::Mapping, BootInfo, BootloaderConfig};

static CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config.kernel_stack_size = 128 * 1024;
    config
};
bootloader_api::entry_point!(kernel_main, config = &CONFIG);

fn kernel_main(info: &'static mut BootInfo) -> ! {
    x86_64::instructions::interrupts::disable();
    arch::serial::init();
    log!("GENERIC: boot\n");

    arch::interrupts::init();
    log!("[ok] GDT / TSS / IDT\n");

    // Execute a small function compiled from Recontrol and linked directly into
    // this no_std kernel image. This validates the compiler/kernel ABI before
    // relying on Recontrol for larger system components.
    #[cfg(feature = "smoke")]
    recontrol::verify();

    // Keep generic allocation policy separate from x86_64 page-table mechanics:
    // mm owns the PMM/heap policy, arch::memory owns active page-table access.
    mm::init(info);
    process::init();

    let block_device = match drivers::block::virtio_blk::VirtioBlock::probe() {
        Ok(Some(device)) => Some(alloc::boxed::Box::new(device)
            as alloc::boxed::Box<dyn kernel_core::block::BlockDevice>),
        Ok(None) => None,
        Err(error) => {
            log!("[warn] virtio-blk initialization failed: {}\n", error);
            None
        }
    };
    let archive = fs::initramfs::boot_archive(info).expect("missing or invalid boot ramdisk");
    fs::init(block_device, archive);

    // Discover ACPI interrupt topology, install xAPIC/IOAPIC routing, initialize
    // PS/2 event queues and start the first Generic system timer.
    arch::platform::init(info);
    sched::init();

    #[cfg(feature = "smoke")]
    sched::smoke_test();

    #[cfg(feature = "text-console")]
    if let Some(frame) = info.framebuffer.take() {
        drivers::gpu::terminal::init(frame);
    }
    #[cfg(not(feature = "text-console"))]
    if let Some(framebuffer) = info.framebuffer.as_mut() {
        let framebuffer_info = framebuffer.info();
        drivers::gpu::display::init(framebuffer);
        log!(
            "[ok] display ABI bridge {}x{} XRGB8888 userspace present\n",
            framebuffer_info.width,
            framebuffer_info.height
        );
    }

    #[cfg(feature = "smoke")]
    {
        process::init_probe();
        process::fault_smoke_test();
        process::preemption_smoke_test();
        process::uapi_smoke_test();
        x86_64::instructions::interrupts::int3();
        log!("[ok] breakpoint returned\n");
    }
    log!("GENERIC: READY\n");

    #[cfg(feature = "smoke")]
    {
        if let Some(framebuffer) = info.framebuffer.as_mut() {
            let mut console = drivers::gpu::framebuffer::Console::new(framebuffer);
            for byte in b"GENERIC framebuffer console smoke\n" {
                console.write_byte(*byte);
            }
            log!("[ok] framebuffer console smoke\n");
        }
        arch::exit(true);
    }

    #[cfg(not(feature = "smoke"))]
    {
        match process::supervise_init() {
            Ok(exit) => log!("[warn] PID 1 exited with status {}\n", exit),
            Err(error) => log!("[warn] PID 1 could not start: {}\n", error),
        }

        #[cfg(feature = "diagnostics")]
        if let Some(framebuffer) = info.framebuffer.as_mut() {
            let console = drivers::gpu::framebuffer::Console::new(framebuffer);
            shell::run(console);
        }

        emergency::run()
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    log!("GENERIC: PANIC: {}\n", info);
    #[cfg(feature = "smoke")]
    arch::exit(false);
    #[cfg(not(feature = "smoke"))]
    arch::halt()
}

#[alloc_error_handler]
fn alloc_error(layout: core::alloc::Layout) -> ! {
    panic!("kernel allocation failed: {layout:?}")
}
