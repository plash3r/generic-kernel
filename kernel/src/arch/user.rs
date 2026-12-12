use core::{
    arch::global_asm,
    sync::atomic::{AtomicU64, AtomicU8, Ordering},
};
use x86_64::VirtAddr;

const EXIT_SENTINEL: i64 = -1;
const PAUSE_SENTINEL: i64 = -8;
const EXEC_SENTINEL: i64 = -19;
const FORK_SENTINEL: i64 = -20;
const SIGRETURN_SENTINEL: i64 = -21;
const WAIT_SENTINEL: i64 = -22;
const THREAD_EXIT_SENTINEL: i64 = -23;
const RAX_SLOT: usize = 14;
const RDI_SLOT: usize = 9;
const RDX_SLOT: usize = 11;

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
    ThreadExited(u64),
    ReplaceImage,
}

pub enum Suspension {
    Tick,
    Pause,
    Wait(crate::sched::WaitKey),
}

#[derive(Clone)]
#[repr(C)]
struct TrapFrame {
    registers: [u64; 15],
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

#[derive(Clone)]
#[repr(C, align(16))]
pub struct UserContext {
    frame: TrapFrame,
    fx_state: [u8; 512],
}

impl UserContext {
    pub fn new(rip: u64, rsp: u64) -> Self {
        let (cs, ss) = crate::arch::interrupts::user_selectors();
        let mut context = UserContext {
            frame: TrapFrame {
                registers: [0; 15],
                rip,
                cs: cs.into(),
                rflags: 0x202,
                rsp,
                ss: ss.into(),
            },
            fx_state: [0; 512],
        };
        context.fx_state[..2].copy_from_slice(&0x037f_u16.to_le_bytes()); // x87 control word
        context.fx_state[24..28].copy_from_slice(&0x1f80_u32.to_le_bytes()); // MXCSR
        context
    }

    pub fn set_first_argument(&mut self, value: u64) {
        self.frame.registers[RDI_SLOT] = value;
    }

    pub fn set_return_value(&mut self, value: u64) {
        self.frame.registers[RAX_SLOT] = value;
    }

    fn enter_signal(&mut self, signal: u8, entry: u64, restorer: u64) -> Result<(), &'static str> {
        // Preserve the red zone and give the handler a normal SysV call stack.
        let below_red_zone = self
            .frame
            .rsp
            .checked_sub(128)
            .ok_or("invalid signal stack")?;
        let rsp = (below_red_zone & !15)
            .checked_sub(8)
            .ok_or("invalid signal stack")?;
        crate::mm::copy_to_user(rsp, &restorer.to_le_bytes(), 8)?;
        self.frame.registers[RDI_SLOT] = u64::from(signal);
        self.frame.rip = entry;
        self.frame.rsp = rsp;
        self.frame.rflags &= !((1 << 8) | (1 << 10)); // TF and DF
        Ok(())
    }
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

    // SYSCALL saves RIP and flags in RCX/R11 but leaves RSP in userspace.
    // FMASK disables interrupts before touching the single-CPU scratch slot.
    .global generic_linux_entry
generic_linux_entry:
    mov [rip + LINUX_USER_RSP], rsp
    mov rsp, [rip + LINUX_KERNEL_RSP]
    push qword ptr [rip + LINUX_SS]
    push qword ptr [rip + LINUX_USER_RSP]
    push r11
    push qword ptr [rip + LINUX_CS]
    push rcx
    PUSH_USER_REGISTERS
    mov rdi, rsp
    sub rsp, 512
    fxsave64 [rsp]
    call generic_linux_dispatch
    fxrstor64 [rsp]
    add rsp, 512
    cmp rdx, 3
    je .Lgeneric_user_exec
    cmp rdx, 8
    jb .Llinux_normal
    mov byte ptr [rip + GENERIC_USER_EVENT], dl
    jmp .Lgeneric_save_context
.Llinux_normal:
    cmp rdx, 2
    jne .Llinux_check_exit
    mov byte ptr [rip + GENERIC_USER_EVENT], 7
.Llinux_check_exit:
    test rdx, rdx
    jnz .Lgeneric_return_to_kernel
    mov [rsp + {rax_offset}], rax
    jmp .Lgeneric_restore_user_registers

    .global generic_int80_entry
    .type generic_int80_entry,@function
generic_int80_entry:
    cld
    PUSH_USER_REGISTERS

    mov rdi, [rsp + {rax_offset}]
    mov rsi, [rsp + 72]
    mov rdx, [rsp + 64]
    mov rcx, [rsp + 88]
    mov r8, [rsp + 128]
    call generic_syscall_dispatch

    cmp rax, {exit_sentinel}
    je .Lgeneric_user_exit
    cmp rax, {pause_sentinel}
    je .Lgeneric_user_pause
    cmp rax, {exec_sentinel}
    je .Lgeneric_user_exec
    cmp rax, {fork_sentinel}
    je .Lgeneric_user_fork
    cmp rax, {sigreturn_sentinel}
    je .Lgeneric_user_sigreturn
    cmp rax, {wait_sentinel}
    je .Lgeneric_user_wait
    cmp rax, {thread_exit_sentinel}
    je .Lgeneric_thread_exit

    mov [rsp + {rax_offset}], rax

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

.Lgeneric_user_wait:
    mov byte ptr [rip + GENERIC_USER_EVENT], 6
    jmp .Lgeneric_save_context

.Lgeneric_user_sigreturn:
    mov byte ptr [rip + GENERIC_USER_EVENT], 5
    jmp .Lgeneric_save_context

.Lgeneric_user_fork:
    mov byte ptr [rip + GENERIC_USER_EVENT], 4
    jmp .Lgeneric_save_context

.Lgeneric_user_pause:
    mov qword ptr [rsp + {rax_offset}], 0
    mov byte ptr [rip + GENERIC_USER_EVENT], 2
.Lgeneric_save_context:
    mov rdi, [rip + GENERIC_USER_CONTEXT]
    fxsave64 [rdi + {fx_offset}]
    mov rsi, rsp
    mov ecx, {frame_words}
    rep movsq
    xor eax, eax
    jmp .Lgeneric_return_to_kernel

.Lgeneric_thread_exit:
    mov byte ptr [rip + GENERIC_USER_EVENT], 7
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
    exit_sentinel = const EXIT_SENTINEL,
    pause_sentinel = const PAUSE_SENTINEL,
    exec_sentinel = const EXEC_SENTINEL,
    fork_sentinel = const FORK_SENTINEL,
    sigreturn_sentinel = const SIGRETURN_SENTINEL,
    wait_sentinel = const WAIT_SENTINEL,
    thread_exit_sentinel = const THREAD_EXIT_SENTINEL,
    rax_offset = const RAX_SLOT * core::mem::size_of::<u64>(),
    fx_offset = const core::mem::offset_of!(UserContext, fx_state),
    frame_words = const core::mem::size_of::<TrapFrame>() / 8,
);

unsafe extern "C" {
    fn generic_enter_user(context: *mut UserContext) -> u64;
    fn generic_timer_entry();
    fn generic_int80_entry();
    fn generic_linux_entry();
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
            flags.remove(Cr4Flags::OSXSAVE | Cr4Flags::FSGSBASE);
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

pub fn write_user_fs_base(base: VirtAddr) {
    x86_64::registers::model_specific::FsBase::write(base);
}

pub fn enter(
    user_rip: u64,
    user_rsp: u64,
    saved_context: Option<alloc::boxed::Box<UserContext>>,
    mut on_suspend: impl FnMut(Suspension) -> bool,
) -> Execution {
    let mut context =
        saved_context.map_or_else(|| UserContext::new(user_rip, user_rsp), |saved| *saved);

    let status = loop {
        use crate::process::{self, Delivery};
        if let Some(exit) = process::thread::group_exit() {
            return signal_exit(exit);
        }
        match process::poll_signal() {
            Some(Delivery::Terminate(signal)) => return signal_exit(Exit::Signal(signal)),
            Some(Delivery::Handler {
                signal,
                entry,
                restorer,
            }) => {
                if process::save_signal_context(&context, signal).is_err() {
                    return signal_exit(Exit::Signal(signal));
                }
                if context.enter_signal(signal, entry, restorer).is_err() {
                    return signal_exit(Exit::Fault(Fault::MemoryAccess));
                }
            }
            None => {}
        }

        let event = x86_64::instructions::interrupts::without_interrupts(|| {
            LAST_CPL.store(0, Ordering::SeqCst);
            LAST_FAULT.store(0, Ordering::SeqCst);
            // SAFETY: RIP, RSP and selectors are valid in the active private CR3.
            // Trap assembly uses these pointers only until this same CPU returns here.
            unsafe {
                GENERIC_USER_EVENT = 0;
                let kernel_fs = x86_64::registers::model_specific::FsBase::read();
                write_user_fs_base(process::thread::fs_base());
                let status = generic_enter_user(&mut context);
                write_user_fs_base(kernel_fs);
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
        if kind == 8 {
            let value = process::fork_current(&context)
                .unwrap_or_else(crate::compat::linux::syscall::errno);
            context.set_return_value(value);
            continue;
        }
        if kind == 9 {
            let r = &context.frame.registers;
            if let Some(key) = crate::compat::linux::syscall::wait_key(r[RAX_SLOT], r[RDI_SLOT]) {
                if process::has_pending_signal() || on_suspend(Suspension::Wait(key)) {
                    context.set_return_value((-4i64) as u64);
                } else {
                    // Retry the two-byte SYSCALL after revalidating all arguments.
                    context.frame.rip -= 2;
                }
            } else {
                context.set_return_value((-9i64) as u64);
            }
            continue;
        }
        if kind == 4 {
            let result = crate::process::fork_current(&context).unwrap_or_else(|error| error);
            context.set_return_value(result);
            continue;
        }
        if kind == 5 {
            match crate::process::finish_signal_handler() {
                Some(saved) => context = *saved,
                None => context.set_return_value(generic_uapi::EINVAL),
            }
            continue;
        }
        if kind == 7 {
            LAST_EXIT.store(status, Ordering::SeqCst);
            return Execution::ThreadExited(status);
        }
        if kind == 6 {
            let registers = &context.frame.registers;
            if let Some(key) = crate::process::syscall_wait_key(
                registers[RAX_SLOT],
                registers[RDI_SLOT],
                registers[RDX_SLOT],
            ) {
                if registers[RAX_SLOT] == generic_uapi::SYS_FUTEX_WAIT {
                    let interrupted =
                        process::has_pending_signal() || on_suspend(Suspension::Wait(key));
                    context.set_return_value(if interrupted { generic_uapi::EINTR } else { 0 });
                } else {
                    // INT imm8 is two bytes. Revalidate buffers and resource state on retry.
                    context.frame.rip -= 2;
                    if !process::has_pending_signal() {
                        on_suspend(Suspension::Wait(key));
                    }
                }
            } else {
                context.set_return_value(generic_uapi::EBADF);
            }
            continue;
        }
        on_suspend(if kind == 2 {
            Suspension::Pause
        } else {
            Suspension::Tick
        });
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

fn signal_exit(exit: Exit) -> Execution {
    LAST_EXIT.store(exit.status(), Ordering::SeqCst);
    Execution::Exited(exit)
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
    use crate::syscall::{self, Outcome};

    LAST_CPL.store(caller_cs & 3, Ordering::SeqCst);
    let outcome = syscall::dispatch(number, arg0, arg1, arg2);
    match outcome {
        Outcome::Return(value) => value,
        Outcome::Exit(status) | Outcome::ThreadExit(status) => {
            // SAFETY: the syscall interrupt gate masks interrupts on this CPU.
            unsafe { GENERIC_USER_EXIT_CODE = status };
            if matches!(outcome, Outcome::ThreadExit(_)) {
                THREAD_EXIT_SENTINEL as u64
            } else {
                EXIT_SENTINEL as u64
            }
        }
        Outcome::Pause => PAUSE_SENTINEL as u64,
        Outcome::ReplaceImage => EXEC_SENTINEL as u64,
        Outcome::Fork => FORK_SENTINEL as u64,
        Outcome::SignalReturn => SIGRETURN_SENTINEL as u64,
        Outcome::Wait => WAIT_SENTINEL as u64,
    }
}

#[no_mangle]
static mut LINUX_USER_RSP: u64 = 0;
#[no_mangle]
static mut LINUX_KERNEL_RSP: u64 = 0;
#[no_mangle]
static mut LINUX_CS: u64 = 0;
#[no_mangle]
static mut LINUX_SS: u64 = 0;

pub(super) fn init_syscall(stack: VirtAddr, kernel_cs: u16, cs: u16, ss: u16) {
    use x86_64::registers::{
        model_specific::{Efer, EferFlags, LStar, SFMask, Star},
        rflags::RFlags,
    };
    // SAFETY: bootstrap CPU, interrupts disabled. Kernel SS immediately follows
    // kernel CS in the GDT. Return uses IRETQ with explicit ring-3 selectors.
    unsafe {
        LINUX_KERNEL_RSP = stack.as_u64();
        LINUX_CS = cs.into();
        LINUX_SS = ss.into();
        Star::write_raw(0, kernel_cs);
        LStar::write(VirtAddr::new(generic_linux_entry as usize as u64));
        SFMask::write(
            RFlags::INTERRUPT_FLAG
                | RFlags::DIRECTION_FLAG
                | RFlags::TRAP_FLAG
                | RFlags::ALIGNMENT_CHECK
                | RFlags::NESTED_TASK,
        );
        Efer::update(|flags| flags.insert(EferFlags::SYSTEM_CALL_EXTENSIONS));
    }
}

// Separate result and control registers so negative errno values never
// collide with the native interrupt gate's scheduler sentinels.
#[repr(C)]
struct LinuxResult {
    value: u64,
    exit: u64,
}
#[no_mangle]
extern "C" fn generic_linux_dispatch(frame: &TrapFrame) -> LinuxResult {
    let (rip, rsp) = (frame.rip, frame.rsp);
    let r = &frame.registers;
    LAST_CPL.store(3, Ordering::SeqCst);
    use crate::compat::linux::syscall::{dispatch, Action};
    // IRETQ faults in ring 0 on a noncanonical return frame.
    if (rip | rsp) >> 47 != 0 {
        LAST_FAULT.store(Fault::MemoryAccess as u8, Ordering::SeqCst);
        return LinuxResult {
            value: 139,
            exit: 1,
        };
    }
    match dispatch(
        r[RAX_SLOT],
        [r[RDI_SLOT], r[8], r[RDX_SLOT], r[5], r[7], r[6]],
    ) {
        Action::Fork => LinuxResult { value: 0, exit: 8 },
        Action::Exec => LinuxResult { value: 0, exit: 3 },
        Action::Wait => LinuxResult { value: 0, exit: 9 },
        Action::Exit(value) => LinuxResult { value, exit: 1 },
        Action::ThreadExit(value) => LinuxResult { value, exit: 2 },
        Action::Return(value) => LinuxResult { value, exit: 0 },
    }
}
