use core::{
    arch::global_asm,
    sync::atomic::{AtomicU64, AtomicU8, Ordering},
};
use x86_64::VirtAddr;

use generic_uapi::*;

const EXIT_SENTINEL: u64 = u64::MAX;
const PAUSE_SENTINEL: u64 = (-8i64) as u64;
const EXEC_SENTINEL: u64 = (-19i64) as u64;
const MAX_WRITE_BYTES: usize = 4096;
const DISPLAY_INFO_BYTES: usize = 32;

static LAST_CPL: AtomicU64 = AtomicU64::new(0);
static LAST_EXIT: AtomicU64 = AtomicU64::new(0);
static LAST_FAULT: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Fault {
    IllegalInstruction = 4,
    Arithmetic = 8,
    MemoryAccess = 11,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exit {
    Status(u64),
    Fault(Fault),
    Signal(u8),
}

impl Exit {
    pub fn status(self) -> u64 {
        match self {
            Self::Status(status) => status,
            Self::Fault(fault) => 128 + fault as u64,
            Self::Signal(signal) => 128 + u64::from(signal),
        }
    }
}

pub enum Execution {
    Exited(Exit),
    ReplaceImage,
}

#[repr(C)]
struct TrapFrame {
    registers: [u64; 15],
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

#[repr(C, align(16))]
struct UserContext {
    frame: TrapFrame,
    fx_state: [u8; 512],
}

#[no_mangle]
static mut GENERIC_USER_CONTEXT: *mut UserContext = core::ptr::null_mut();
#[no_mangle]
static mut GENERIC_USER_EVENT: u8 = 0;
#[no_mangle]
static mut GENERIC_USER_KERNEL_RSP: u64 = 0;
#[no_mangle]
static mut GENERIC_USER_EXIT_CODE: u64 = 0;

global_asm!(
    r#"
    .text
    .macro PUSH_USER_REGISTERS
    push rax
    push rbx
    push rcx
    push rdx
    push rbp
    push rdi
    push rsi
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    .endm

    .global generic_enter_user
    .type generic_enter_user,@function
generic_enter_user:
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15

    mov [rip + GENERIC_USER_KERNEL_RSP], rsp
    mov [rip + GENERIC_USER_CONTEXT], rdi
    fxrstor64 [rdi + {fx_offset}]
    mov rsp, rdi
    jmp .Lgeneric_restore_user_registers
    .size generic_enter_user, .-generic_enter_user

    .global generic_timer_entry
    .type generic_timer_entry,@function
generic_timer_entry:
    test byte ptr [rsp + 8], 3
    jz generic_kernel_timer_interrupt

    cld
    PUSH_USER_REGISTERS
    mov byte ptr [rip + GENERIC_USER_EVENT], 1
    jmp .Lgeneric_save_context
    .size generic_timer_entry, .-generic_timer_entry

    .global generic_int80_entry
    .type generic_int80_entry,@function
generic_int80_entry:
    cld
    PUSH_USER_REGISTERS

    mov rdi, [rsp + 112]
    mov rsi, [rsp + 72]
    mov rdx, [rsp + 64]
    mov rcx, [rsp + 88]
    mov r8, [rsp + 128]
    call generic_syscall_dispatch

    cmp rax, -1
    je .Lgeneric_user_exit
    cmp rax, -8
    je .Lgeneric_user_pause
    cmp rax, -19
    je .Lgeneric_user_exec

    mov [rsp + 112], rax

.Lgeneric_restore_user_registers:
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rsi
    pop rdi
    pop rbp
    pop rdx
    pop rcx
    pop rbx
    pop rax
    iretq

.Lgeneric_user_exec:
    mov byte ptr [rip + GENERIC_USER_EVENT], 3
    xor eax, eax
    jmp .Lgeneric_return_to_kernel

.Lgeneric_user_pause:
    mov qword ptr [rsp + 112], 0
    mov byte ptr [rip + GENERIC_USER_EVENT], 2
.Lgeneric_save_context:
    mov rdi, [rip + GENERIC_USER_CONTEXT]
    fxsave64 [rdi + {fx_offset}]
    mov rsi, rsp
    mov ecx, {frame_words}
    rep movsq
    xor eax, eax
    jmp .Lgeneric_return_to_kernel

.Lgeneric_user_exit:
    mov rax, [rip + GENERIC_USER_EXIT_CODE]
    jmp .Lgeneric_return_to_kernel
    .size generic_int80_entry, .-generic_int80_entry

    .global generic_abort_user
    .type generic_abort_user,@function
generic_abort_user:
    mov rax, rdi
.Lgeneric_return_to_kernel:
    mov rsp, [rip + GENERIC_USER_KERNEL_RSP]
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret
    .size generic_abort_user, .-generic_abort_user
"#,
    fx_offset = const core::mem::offset_of!(UserContext, fx_state),
    frame_words = const core::mem::size_of::<TrapFrame>() / 8,
);

unsafe extern "C" {
    fn generic_enter_user(context: *mut UserContext) -> u64;
    fn generic_timer_entry();
    fn generic_int80_entry();
    fn generic_abort_user(status: u64) -> !;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Diagnostics {
    pub last_cpl: u8,
    pub last_exit: u64,
}

pub fn timer_entry_address() -> VirtAddr {
    VirtAddr::new(generic_timer_entry as usize as u64)
}

pub fn init_context_state() {
    use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags};

    // SAFETY: this runs once on the bootstrap CPU before running any user context.
    // Generic uses the x86-64 baseline x87/SSE state until extended state is supported.
    unsafe {
        Cr0::update(|flags| {
            flags.remove(Cr0Flags::EMULATE_COPROCESSOR | Cr0Flags::TASK_SWITCHED);
            flags.insert(Cr0Flags::MONITOR_COPROCESSOR | Cr0Flags::NUMERIC_ERROR);
        });
        Cr4::update(|flags| {
            flags.remove(Cr4Flags::OSXSAVE);
            flags.insert(Cr4Flags::OSFXSR | Cr4Flags::OSXMMEXCPT_ENABLE);
        });
    }
}

pub fn syscall_entry_address() -> VirtAddr {
    VirtAddr::new(generic_int80_entry as usize as u64)
}

pub fn diagnostics() -> Diagnostics {
    Diagnostics {
        last_cpl: LAST_CPL.load(Ordering::SeqCst) as u8,
        last_exit: LAST_EXIT.load(Ordering::SeqCst),
    }
}

pub fn enter(
    user_rip: u64,
    user_rsp: u64,
    mut on_suspend: impl FnMut(bool) -> Option<u8>,
) -> Execution {
    let (cs, ss) = crate::arch::interrupts::user_selectors();
    let mut context = UserContext {
        frame: TrapFrame {
            registers: [0; 15],
            rip: user_rip,
            cs: cs.into(),
            rflags: 0x202,
            rsp: user_rsp,
            ss: ss.into(),
        },
        fx_state: [0; 512],
    };
    context.fx_state[..2].copy_from_slice(&0x037f_u16.to_le_bytes()); // x87 control word
    context.fx_state[24..28].copy_from_slice(&0x1f80_u32.to_le_bytes()); // MXCSR

    let status = loop {
        let event = x86_64::instructions::interrupts::without_interrupts(|| {
            LAST_CPL.store(0, Ordering::SeqCst);
            LAST_FAULT.store(0, Ordering::SeqCst);
            // SAFETY: RIP, RSP and selectors are valid in the active private CR3.
            // Trap assembly uses these pointers only until this same CPU returns here.
            unsafe {
                GENERIC_USER_EVENT = 0;
                let status = generic_enter_user(&mut context);
                GENERIC_USER_KERNEL_RSP = 0;
                GENERIC_USER_CONTEXT = core::ptr::null_mut();
                let event = GENERIC_USER_EVENT;
                if event == 1 {
                    crate::arch::timer::interrupt();
                    crate::arch::apic::eoi();
                }
                (status, event)
            }
        });
        let (status, kind) = event;
        if kind == 0 {
            break status;
        }
        if kind == 3 {
            return Execution::ReplaceImage;
        }
        if let Some(signal) = on_suspend(kind == 2) {
            let exit = Exit::Signal(signal);
            LAST_EXIT.store(exit.status(), Ordering::SeqCst);
            return Execution::Exited(exit);
        }
    };

    assert_eq!(LAST_CPL.load(Ordering::SeqCst), 3);
    LAST_EXIT.store(status, Ordering::SeqCst);
    Execution::Exited(match LAST_FAULT.load(Ordering::SeqCst) {
        0 => Exit::Status(status),
        4 => Exit::Fault(Fault::IllegalInstruction),
        8 => Exit::Fault(Fault::Arithmetic),
        11 => Exit::Fault(Fault::MemoryAccess),
        _ => unreachable!("invalid fault classification"),
    })
}

pub fn abort_on_fault(fault: Fault) -> ! {
    LAST_CPL.store(3, Ordering::SeqCst);
    LAST_FAULT.store(fault as u8, Ordering::SeqCst);
    // SAFETY: only a ring-3 fault handler calls this with interrupts masked.
    // Enter saved the current kernel continuation before switching to ring 3.
    unsafe { generic_abort_user(Exit::Fault(fault).status()) }
}

#[no_mangle]
extern "C" fn generic_syscall_dispatch(
    number: u64,
    arg0: u64,
    arg1: u64,
    arg2: u64,
    caller_cs: u64,
) -> u64 {
    LAST_CPL.store(caller_cs & 3, Ordering::SeqCst);

    match number {
        SYS_EXIT => {
            // SAFETY: syscall entry is an interrupt gate, so interrupts are
            // masked while this single-CPU bootstrap syscall path updates it.
            unsafe {
                GENERIC_USER_EXIT_CODE = arg0;
            }
            EXIT_SENTINEL
        }
        SYS_TICKS => crate::arch::timer::ticks(),
        SYS_WRITE => {
            let Ok(length) = usize::try_from(arg2) else {
                return E2BIG;
            };
            let data = match crate::mm::copy_from_user(arg1, length, MAX_WRITE_BYTES) {
                Ok(data) => data,
                Err("userspace buffer exceeds syscall limit") => return E2BIG,
                Err(_) => return EFAULT,
            };
            match crate::process::write_current_fd(arg0, &data) {
                Ok(written) => written as u64,
                Err(error) => error,
            }
        }
        SYS_READ | SYS_READDIR => {
            let Ok(length) = usize::try_from(arg2) else {
                return E2BIG;
            };
            if length > MAX_WRITE_BYTES {
                return E2BIG;
            }
            if crate::mm::validate_user_range(arg1, length, true).is_err() {
                return EFAULT;
            }
            let mut buffer = [0; MAX_WRITE_BYTES];
            let result = if number == SYS_READ {
                crate::process::read_fd(arg0, &mut buffer[..length])
            } else {
                crate::process::read_dir_fd(arg0, &mut buffer[..length])
            };
            match result {
                Ok(count) => {
                    if crate::mm::copy_to_user(arg1, &buffer[..count], MAX_WRITE_BYTES).is_err() {
                        return EFAULT;
                    }
                    count as u64
                }
                Err(error) => error,
            }
        }
        SYS_OPEN => match user_path(arg0, arg1) {
            Ok(path) => crate::process::open_fd(&path, arg2).unwrap_or_else(|error| error),
            Err(error) => error,
        },
        SYS_CLOSE => crate::process::close_fd(arg0).unwrap_or_else(|error| error),
        SYS_DUP => crate::process::dup_fd(arg0).unwrap_or_else(|error| error),
        SYS_SEEK => crate::process::seek_fd(arg0, arg1).unwrap_or_else(|error| error),
        SYS_KIND | SYS_MKDIR | SYS_REMOVE => {
            let path = match user_path(arg0, arg1) {
                Ok(path) => path,
                Err(error) => return error,
            };
            if number == SYS_KIND {
                return match crate::vfs::metadata(&path) {
                    Ok(info) => match info.kind {
                        kernel_core::vfs::NodeKind::File => 1,
                        kernel_core::vfs::NodeKind::Directory => 2,
                    },
                    Err(error) => crate::process::fs_error(error),
                };
            }
            if let Err(error) = crate::process::require_root() {
                return error;
            }
            let result = if number == SYS_MKDIR {
                crate::vfs::mkdir(&path)
            } else {
                crate::vfs::remove(&path)
            };
            result.map_or_else(crate::process::fs_error, |()| 0)
        }
        SYS_GET_ID => crate::process::get_id(arg0 != 0).unwrap_or_else(|error| error),
        SYS_SET_IDS => crate::process::change_ids(arg0, arg1).unwrap_or_else(|error| error),
        SYS_MMAP | SYS_MUNMAP | SYS_MPROTECT | SYS_BRK => {
            crate::process::with_vm(|space| match number {
                SYS_MMAP => space.mmap(arg0, arg1, arg2),
                SYS_MUNMAP => space.munmap(arg0, arg1),
                SYS_MPROTECT => space.mprotect(arg0, arg1, arg2),
                _ => space.brk(arg0),
            })
            .unwrap_or_else(|error| error)
        }
        SYS_PIPE => {
            if crate::mm::validate_user_range(arg0, 16, true).is_err() {
                return EFAULT;
            }
            let [reader, writer] = match crate::process::pipe() {
                Ok(pair) => pair,
                Err(error) => return error,
            };
            let mut pair = [0; 16];
            pair[..8].copy_from_slice(&reader.to_le_bytes());
            pair[8..].copy_from_slice(&writer.to_le_bytes());
            if crate::mm::copy_to_user(arg0, &pair, 16).is_err() {
                let _ = crate::process::close_fd(reader);
                let _ = crate::process::close_fd(writer);
                return EFAULT;
            }
            0
        }
        SYS_KILL => crate::process::send_signal(arg0, arg1).unwrap_or_else(|error| error),
        SYS_POWER => {
            if let Err(error) = crate::process::require_root() {
                return error;
            }
            match arg0 {
                0 => crate::arch::halt(),
                1 => crate::arch::reboot(),
                _ => EINVAL,
            }
        }
        SYS_SPAWN => match user_path(arg0, arg1) {
            Ok(path) => crate::process::spawn_child(&path).unwrap_or(ENOENT),
            Err(error) => error,
        },
        SYS_EXEC => {
            let path = match user_path(arg0, arg1) {
                Ok(path) => path,
                Err(error) => return error,
            };
            match crate::process::queue_exec(path) {
                Ok(()) => EXEC_SENTINEL,
                Err(error) => error,
            }
        }
        SYS_WAIT => {
            let Ok(parent) = crate::process::current_pid() else {
                return ECHILD;
            };
            let (pid, exit) = match crate::process::wait_child(parent, arg0) {
                Ok(Some(child)) => child,
                Ok(None) => return EAGAIN,
                Err(_) => return ECHILD,
            };
            if crate::mm::copy_to_user(arg1, &exit.status().to_le_bytes(), 8).is_err() {
                return EFAULT;
            }
            crate::process::reap(parent, pid);
            pid
        }
        SYS_PAUSE => PAUSE_SENTINEL,
        SYS_DISPLAY_INFO => {
            let Ok(length) = usize::try_from(arg1) else {
                return EINVAL;
            };
            if length < DISPLAY_INFO_BYTES {
                return EINVAL;
            }
            let Some(info) = crate::arch::display::info() else {
                return ENODEV;
            };
            let Ok(width) = u32::try_from(info.width) else {
                return EINVAL;
            };
            let Ok(height) = u32::try_from(info.height) else {
                return EINVAL;
            };
            let mut bytes = [0u8; DISPLAY_INFO_BYTES];
            write_u32(&mut bytes, 0, crate::arch::display::ABI_VERSION);
            write_u32(&mut bytes, 4, width);
            write_u32(&mut bytes, 8, height);
            write_u32(&mut bytes, 12, width);
            write_u32(&mut bytes, 16, 4);
            write_u32(&mut bytes, 20, crate::arch::display::SOURCE_FORMAT_XRGB8888);
            write_u32(&mut bytes, 24, info.native_pixel_format);
            if crate::mm::copy_to_user(arg0, &bytes, DISPLAY_INFO_BYTES).is_err() {
                return EFAULT;
            }
            0
        }
        SYS_DISPLAY_PRESENT => {
            if let Err(error) = crate::process::require_root() {
                return error;
            }
            let Ok(length) = usize::try_from(arg1) else {
                return EINVAL;
            };
            match crate::arch::display::present_xrgb8888(arg0, length) {
                Ok(()) => 0,
                Err("invalid userspace read buffer") => EFAULT,
                Err(_) => EINVAL,
            }
        }
        SYS_INPUT_POLL => {
            if let Err(error) = crate::process::require_root() {
                return error;
            }
            let Ok(length) = usize::try_from(arg1) else {
                return EINVAL;
            };
            if length < crate::arch::input::PACKET_BYTES {
                return EINVAL;
            }
            let Some(packet) = crate::arch::input::poll() else {
                return 0;
            };
            let bytes = packet.encode();
            if crate::mm::copy_to_user(arg0, &bytes, crate::arch::input::PACKET_BYTES).is_err() {
                return EFAULT;
            }
            1
        }
        _ => ENOSYS,
    }
}

fn user_path(address: u64, size: u64) -> Result<alloc::string::String, u64> {
    let len = usize::try_from(size).map_err(|_| E2BIG)?;
    if len == 0 || len > 1024 {
        return Err(EINVAL);
    }
    let bytes = crate::mm::copy_from_user(address, len, 1024).map_err(|_| EFAULT)?;
    let path = alloc::string::String::from_utf8(bytes).map_err(|_| EINVAL)?;
    if !path.starts_with('/') || path.contains('\0') {
        return Err(EINVAL);
    }
    Ok(path)
}

fn write_u32(bytes: &mut [u8; DISPLAY_INFO_BYTES], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
