use super::user::{self, Fault};
use spin::Lazy;
use x86_64::{
    instructions::{
        segmentation::{Segment, CS, DS, ES, SS},
        tables::load_tss,
    },
    structures::{
        gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector},
        idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode},
        tss::TaskStateSegment,
    },
    PrivilegeLevel, VirtAddr,
};

pub const TIMER_VECTOR: u8 = 0x40;
pub const KEYBOARD_VECTOR: u8 = 0x41;
pub const MOUSE_VECTOR: u8 = 0x42;
pub const SYSCALL_VECTOR: u8 = 0x80;
const SPURIOUS_VECTOR: u8 = 0xff;

const DOUBLE_FAULT_IST: u16 = 0;

#[repr(align(16))]
struct Stack {
    _bytes: [u8; 32 * 1024],
}

static mut FAULT_STACK: Stack = Stack {
    _bytes: [0; 32 * 1024],
};

#[repr(align(16))]
struct PrivilegeStack {
    _bytes: [u8; 64 * 1024],
}

static mut PRIVILEGE_STACK: PrivilegeStack = PrivilegeStack {
    _bytes: [0; 64 * 1024],
};

static TSS: Lazy<TaskStateSegment> = Lazy::new(|| {
    let mut tss = TaskStateSegment::new();
    let start = core::ptr::addr_of_mut!(FAULT_STACK) as u64;
    tss.interrupt_stack_table[DOUBLE_FAULT_IST as usize] =
        VirtAddr::new(start + core::mem::size_of::<Stack>() as u64);

    let privilege_start = core::ptr::addr_of_mut!(PRIVILEGE_STACK) as u64;
    tss.privilege_stack_table[0] =
        VirtAddr::new(privilege_start + core::mem::size_of::<PrivilegeStack>() as u64);
    tss
});

static GDT: Lazy<(
    GlobalDescriptorTable,
    SegmentSelector,
    SegmentSelector,
    SegmentSelector,
    SegmentSelector,
    SegmentSelector,
)> = Lazy::new(|| {
    let mut gdt = GlobalDescriptorTable::new();
    let code = gdt.append(Descriptor::kernel_code_segment());
    let data = gdt.append(Descriptor::kernel_data_segment());
    let user_data = gdt.append(Descriptor::user_data_segment());
    let user_code = gdt.append(Descriptor::user_code_segment());
    let tss = gdt.append(Descriptor::tss_segment(&TSS));
    (gdt, code, data, user_code, user_data, tss)
});

static IDT: Lazy<InterruptDescriptorTable> = Lazy::new(|| {
    let mut idt = InterruptDescriptorTable::new();
    idt.breakpoint.set_handler_fn(breakpoint);
    idt.divide_error.set_handler_fn(divide_error);
    idt.x87_floating_point.set_handler_fn(divide_error);
    idt.simd_floating_point.set_handler_fn(divide_error);
    idt.invalid_opcode.set_handler_fn(invalid_opcode);
    idt.general_protection_fault
        .set_handler_fn(general_protection);
    idt.page_fault.set_handler_fn(page_fault);
    // SAFETY: TSS has a dedicated static stack at this IST index, loaded before IDT.
    unsafe {
        idt.double_fault
            .set_handler_fn(double_fault)
            .set_stack_index(DOUBLE_FAULT_IST);
    }

    // SAFETY: the assembly entry uses the interrupt frame to route ring-0 and ring-3 ticks.
    unsafe { idt[TIMER_VECTOR].set_handler_addr(user::timer_entry_address()) };
    idt[KEYBOARD_VECTOR].set_handler_fn(keyboard_interrupt);
    idt[MOUSE_VECTOR].set_handler_fn(mouse_interrupt);
    // SAFETY: generic_int80_entry preserves the full interrupted register set,
    // follows the x86 interrupt-frame contract and returns with IRETQ.
    unsafe {
        idt[SYSCALL_VECTOR]
            .set_handler_addr(crate::arch::user::syscall_entry_address())
            .set_privilege_level(PrivilegeLevel::Ring3);
    }
    idt[SPURIOUS_VECTOR].set_handler_fn(spurious_interrupt);
    idt
});

pub fn init() {
    GDT.0.load();
    // SAFETY: selectors reference the newly loaded static GDT.
    unsafe {
        CS::set_reg(GDT.1);
        DS::set_reg(GDT.2);
        ES::set_reg(GDT.2);
        SS::set_reg(GDT.2);
        load_tss(GDT.5);
    }
    IDT.load();
    user::init_context_state();
    let (cs, ss) = user_selectors();
    let stack = TSS.privilege_stack_table[0];
    user::init_syscall(stack, GDT.1 .0, cs, ss);
}

pub fn user_selectors() -> (u16, u16) {
    let code = (GDT.3.index() << 3) | PrivilegeLevel::Ring3 as u16;
    let data = (GDT.4.index() << 3) | PrivilegeLevel::Ring3 as u16;
    (code, data)
}

#[no_mangle]
extern "x86-interrupt" fn generic_kernel_timer_interrupt(_frame: InterruptStackFrame) {
    crate::arch::timer::interrupt();
    crate::arch::apic::eoi();
}

extern "x86-interrupt" fn keyboard_interrupt(_frame: InterruptStackFrame) {
    crate::drivers::input::keyboard::interrupt();
    crate::arch::apic::eoi();
}

extern "x86-interrupt" fn mouse_interrupt(_frame: InterruptStackFrame) {
    if let Some(byte) = crate::drivers::input::ps2::read_interrupt_data(true) {
        crate::drivers::input::mouse::interrupt_byte(byte);
    }
    crate::arch::apic::eoi();
}

extern "x86-interrupt" fn spurious_interrupt(_frame: InterruptStackFrame) {}

extern "x86-interrupt" fn breakpoint(frame: InterruptStackFrame) {
    crate::log!(
        "[exception] breakpoint at {:?}\n",
        frame.instruction_pointer
    );
}

fn abort_user(frame: &InterruptStackFrame, fault: Fault) {
    if frame.code_segment.rpl() == PrivilegeLevel::Ring3 {
        user::abort_on_fault(fault);
    }
}

extern "x86-interrupt" fn divide_error(frame: InterruptStackFrame) {
    abort_user(&frame, Fault::Arithmetic);
    panic!("divide error: {frame:?}");
}

extern "x86-interrupt" fn invalid_opcode(frame: InterruptStackFrame) {
    abort_user(&frame, Fault::IllegalInstruction);
    panic!("invalid opcode: {frame:?}");
}

extern "x86-interrupt" fn general_protection(frame: InterruptStackFrame, code: u64) {
    abort_user(&frame, Fault::MemoryAccess);
    panic!("GP {code:#x}: {frame:?}");
}

extern "x86-interrupt" fn page_fault(frame: InterruptStackFrame, code: PageFaultErrorCode) {
    use kernel_core::vm::Access;
    if frame.code_segment.rpl() == PrivilegeLevel::Ring3
        && !code.contains(PageFaultErrorCode::MALFORMED_TABLE)
    {
        let access = if code.contains(PageFaultErrorCode::INSTRUCTION_FETCH) {
            Access::Execute
        } else if code.contains(PageFaultErrorCode::CAUSED_BY_WRITE) {
            Access::Write
        } else {
            Access::Read
        };
        if let Ok(address) = x86_64::registers::control::Cr2::read() {
            let handled = if code.contains(PageFaultErrorCode::PROTECTION_VIOLATION) {
                access == Access::Write && crate::process::resolve_copy_on_write(address.as_u64())
            } else {
                crate::process::resolve_demand_page(address.as_u64(), access)
            };
            if handled {
                return;
            }
        }
    }
    abort_user(&frame, Fault::MemoryAccess);
    panic!(
        "page fault {:?}, {:?}: {:?}",
        x86_64::registers::control::Cr2::read(),
        code,
        frame
    );
}

extern "x86-interrupt" fn double_fault(frame: InterruptStackFrame, code: u64) -> ! {
    panic!("double fault {code}: {frame:?}");
}
