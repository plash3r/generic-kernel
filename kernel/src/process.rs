use alloc::{string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use kernel_core::{elf::ElfImage, PAGE_SIZE};
use spin::Mutex;

const USER_STACK_BASE: u64 = 0x0000_0000_0080_0000;
const USER_LIMIT: u64 = 1u64 << 39;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessState {
    Ready,
    Running,
    Exited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FdKind {
    Stdin,
    Stdout,
    Stderr,
}

struct Process {
    pid: u64,
    name: String,
    state: ProcessState,
    entry: u64,
    cr3: u64,
    address_space: Option<crate::mm::UserAddressSpace>,
    stack_top: u64,
    fds: [Option<FdKind>; 3],
    exit_code: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub pid: u64,
    pub name: String,
    pub state: ProcessState,
    pub entry: u64,
    pub cr3: u64,
    pub fd_count: usize,
    pub exit_code: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Diagnostics {
    pub probe_ok: bool,
    pub process_count: usize,
    pub last_exit: u64,
    pub kernel_cr3: u64,
    pub process_cr3: u64,
    pub isolated_address_space: bool,
    pub scheduler_task_id: u64,
}

static PROCESSES: Mutex<Vec<Process>> = Mutex::new(Vec::new());
static NEXT_PID: AtomicU64 = AtomicU64::new(1);
static PROBE_OK: AtomicBool = AtomicBool::new(false);
static LAST_EXIT: AtomicU64 = AtomicU64::new(0);
static CURRENT_PID: AtomicU64 = AtomicU64::new(0);
static INIT_PID: AtomicU64 = AtomicU64::new(0);
static INIT_TASK_ID: AtomicU64 = AtomicU64::new(0);

pub fn init_probe() {
    if PROBE_OK.load(Ordering::SeqCst) {
        return;
    }

    let bytes = crate::vfs::read_file("/bin/init").expect("/bin/init missing from initramfs");
    let image = ElfImage::parse(&bytes).expect("invalid /bin/init ELF");

    let kernel_space = crate::mm::active_address_space();
    let physical_before = crate::mm::stats().physical_free;
    let mut process_space = crate::mm::UserAddressSpace::new(kernel_space)
        .expect("failed to create /bin/init address space");
    let process_root = process_space.handle().root;
    assert_ne!(
        kernel_space.root, process_root,
        "userspace process reused the kernel CR3"
    );

    load_image(&image, &mut process_space).expect("failed to map /bin/init");
    process_space
        .map_page(USER_STACK_BASE, true, false, &[])
        .expect("failed to map userspace stack");
    let stack_top = USER_STACK_BASE + PAGE_SIZE;

    let pid = NEXT_PID.fetch_add(1, Ordering::SeqCst);
    {
        let mut processes = PROCESSES.lock();
        processes.push(Process {
            pid,
            name: String::from("/bin/init"),
            state: ProcessState::Ready,
            entry: image.entry(),
            cr3: process_root,
            address_space: Some(process_space),
            stack_top,
            fds: [
                Some(FdKind::Stdin),
                Some(FdKind::Stdout),
                Some(FdKind::Stderr),
            ],
            exit_code: None,
        });
    }

    INIT_PID.store(pid, Ordering::SeqCst);
    let task_id =
        crate::task::spawn("process/init", run_init_process).expect("failed to schedule /bin/init");
    INIT_TASK_ID.store(task_id, Ordering::SeqCst);

    for _ in 0..128 {
        let exited = PROCESSES
            .lock()
            .iter()
            .find(|process| process.pid == pid)
            .map(|process| process.state == ProcessState::Exited)
            .unwrap_or(false);
        if exited {
            break;
        }
        crate::task::yield_now();
    }

    let exit = PROCESSES
        .lock()
        .iter()
        .find(|process| process.pid == pid)
        .and_then(|process| process.exit_code)
        .expect("scheduled /bin/init did not exit");

    assert!(
        exit > 0 && exit != crate::arch::user::ENOSYS,
        "userspace init syscall path failed"
    );

    assert_eq!(crate::mm::stats().physical_free, physical_before);
    PROBE_OK.store(true, Ordering::SeqCst);

    crate::log!("[ok] process released user pages and page tables\n");
    let user = crate::arch::user::diagnostics();
    crate::log!(
        "[ok] process address space: kernel CR3={:#x}, pid1 CR3={:#x}, private page-table tree\n",
        kernel_space.root,
        process_root
    );
    crate::log!(
        "[ok] userspace scheduler task: pid={} task={} ready->running->exited\n",
        pid,
        task_id
    );
    crate::log!(
        "[ok] userspace ELF /bin/init: entry={:#x}, CPL{}, exit={}\n",
        image.entry(),
        user.last_cpl,
        exit
    );
}

fn run_init_process() {
    let pid = INIT_PID.load(Ordering::SeqCst);
    assert_ne!(pid, 0, "scheduled userspace task missing PID");

    let (entry, stack_top, process_space) = {
        let mut processes = PROCESSES.lock();
        let process = processes
            .iter_mut()
            .find(|process| process.pid == pid)
            .expect("scheduled userspace process disappeared");
        assert_eq!(
            process.state,
            ProcessState::Ready,
            "scheduled userspace process was not ready"
        );
        process.state = ProcessState::Running;
        (
            process.entry,
            process.stack_top,
            process
                .address_space
                .take()
                .expect("process owns its address space"),
        )
    };

    let kernel_space = crate::mm::active_address_space();
    let exit = run_user(pid, entry, stack_top, kernel_space, process_space.handle()).status();
    drop(process_space);

    {
        let mut processes = PROCESSES.lock();
        let process = processes
            .iter_mut()
            .find(|process| process.pid == pid)
            .expect("userspace process disappeared after exit");
        process.state = ProcessState::Exited;
        process.exit_code = Some(exit);
    }

    LAST_EXIT.store(exit, Ordering::SeqCst);
}

pub fn launch_graphical_shell() -> Result<u64, &'static str> {
    crate::arch::input::drain();
    run_program("/bin/generic-gui", 16).map(crate::arch::user::Exit::status)
}

#[cfg(feature = "smoke")]
pub fn fault_smoke_test() {
    use crate::arch::user::{Exit, Fault};

    let free = crate::mm::stats().physical_free;
    for (path, expected) in [
        ("/bin/fault-illegal", Fault::IllegalInstruction),
        ("/bin/fault-divide", Fault::Arithmetic),
        ("/bin/fault-page", Fault::MemoryAccess),
    ] {
        assert_eq!(run_program(path, 1), Ok(Exit::Fault(expected)));
        assert_eq!(crate::mm::stats().physical_free, free);
    }
    assert!(matches!(run_program("/bin/init", 1), Ok(Exit::Status(1..))));
    assert_eq!(crate::mm::stats().physical_free, free);
    crate::log!("[ok] user exceptions isolated: invalid opcode, divide, page fault\n");
}

#[cfg(feature = "smoke")]
mod preemption_smoke {
    use super::*;
    use crate::arch::user::Exit;

    static LONG_STARTED: AtomicBool = AtomicBool::new(false);
    static LONG_DONE: AtomicBool = AtomicBool::new(false);
    static SHORT_DONE: AtomicBool = AtomicBool::new(false);

    fn long() {
        LONG_STARTED.store(true, Ordering::SeqCst);
        assert_eq!(run_program("/bin/preempt-long", 1), Ok(Exit::Status(0)));
        assert!(SHORT_DONE.load(Ordering::SeqCst));
        LONG_DONE.store(true, Ordering::SeqCst);
    }

    fn short() {
        assert!(LONG_STARTED.load(Ordering::SeqCst));
        assert_eq!(run_program("/bin/preempt-short", 1), Ok(Exit::Status(0)));
        SHORT_DONE.store(true, Ordering::SeqCst);
    }

    pub fn run() {
        crate::task::spawn("smoke/user-long", long).expect("long user task");
        crate::task::spawn("smoke/user-short", short).expect("short user task");
        let deadline = crate::arch::timer::ticks() + 5 * crate::arch::timer::HZ;
        while !LONG_DONE.load(Ordering::SeqCst) {
            assert!(
                crate::arch::timer::ticks() < deadline,
                "user preemption timed out"
            );
            crate::task::sleep_ticks(1);
        }
        crate::log!("[ok] timer preempted ring 3 and preserved registers and SSE\n");
    }
}

#[cfg(feature = "smoke")]
pub use preemption_smoke::run as preemption_smoke_test;

fn run_program(path: &str, stack_pages: u64) -> Result<crate::arch::user::Exit, &'static str> {
    const STACK_TOP: u64 = 0x0000_0000_0400_0000;

    let bytes = crate::vfs::read_file(path).map_err(|_| "could not read userspace program")?;
    let image = ElfImage::parse(&bytes).map_err(|_| "invalid userspace ELF")?;

    let kernel_space = crate::mm::active_address_space();
    let mut process_space = crate::mm::UserAddressSpace::new(kernel_space)?;
    let process_root = process_space.handle().root;
    if process_root == kernel_space.root {
        return Err("graphical shell reused the kernel CR3");
    }

    load_image(&image, &mut process_space)?;
    for page in 0..stack_pages {
        let address = STACK_TOP
            .checked_sub((page + 1) * PAGE_SIZE)
            .ok_or("graphical shell stack address underflow")?;
        process_space
            .map_page(address, true, false, &[])
            .map_err(|_| "failed to map graphical shell stack")?;
    }

    let pid = NEXT_PID.fetch_add(1, Ordering::SeqCst);
    {
        let mut processes = PROCESSES.lock();
        processes.push(Process {
            pid,
            name: String::from(path),
            state: ProcessState::Ready,
            entry: image.entry(),
            cr3: process_root,
            address_space: None,
            stack_top: STACK_TOP,
            fds: [
                Some(FdKind::Stdin),
                Some(FdKind::Stdout),
                Some(FdKind::Stderr),
            ],
            exit_code: None,
        });
        let process = processes
            .iter_mut()
            .find(|process| process.pid == pid)
            .ok_or("graphical shell process disappeared")?;
        process.state = ProcessState::Running;
    }

    if path == "/bin/generic-gui" {
        crate::log!(
            "[ok] launching Generic GUI: pid={} entry={:#x} CR3={:#x}\n",
            pid,
            image.entry(),
            process_root
        );
    }

    let exit = run_user(
        pid,
        image.entry(),
        STACK_TOP,
        kernel_space,
        process_space.handle(),
    );
    drop(process_space);

    {
        let mut processes = PROCESSES.lock();
        let process = processes
            .iter_mut()
            .find(|process| process.pid == pid)
            .ok_or("graphical shell process disappeared after exit")?;
        process.state = ProcessState::Exited;
        process.exit_code = Some(exit.status());
    }
    LAST_EXIT.store(exit.status(), Ordering::SeqCst);
    Ok(exit)
}

fn run_user(
    pid: u64,
    entry: u64,
    stack_top: u64,
    kernel: crate::mm::AddressSpace,
    user: crate::mm::AddressSpace,
) -> crate::arch::user::Exit {
    fn activate(pid: u64, space: crate::mm::AddressSpace) {
        crate::mm::activate_address_space(space).expect("process CR3 is valid");
        CURRENT_PID.store(pid, Ordering::SeqCst);
    }

    activate(pid, user);
    let exit = crate::arch::user::enter(entry, stack_top, || {
        activate(0, kernel);
        crate::task::checkpoint();
        activate(pid, user);
    });
    activate(0, kernel);
    exit
}

pub fn diagnostics() -> Diagnostics {
    let kernel_cr3 = crate::mm::active_address_space().root;
    let processes = PROCESSES.lock();
    let process_cr3 = processes.first().map(|process| process.cr3).unwrap_or(0);
    Diagnostics {
        probe_ok: PROBE_OK.load(Ordering::SeqCst),
        process_count: processes.len(),
        last_exit: LAST_EXIT.load(Ordering::SeqCst),
        kernel_cr3,
        process_cr3,
        isolated_address_space: process_cr3 != 0 && process_cr3 != kernel_cr3,
        scheduler_task_id: INIT_TASK_ID.load(Ordering::SeqCst),
    }
}

pub fn processes() -> Vec<ProcessInfo> {
    PROCESSES
        .lock()
        .iter()
        .map(|process| ProcessInfo {
            pid: process.pid,
            name: process.name.clone(),
            state: process.state,
            entry: process.entry,
            cr3: process.cr3,
            fd_count: process.fds.iter().flatten().count(),
            exit_code: process.exit_code,
        })
        .collect()
}

pub fn write_current_fd(fd: u64, data: &[u8]) -> Result<usize, &'static str> {
    let pid = CURRENT_PID.load(Ordering::SeqCst);
    if pid == 0 {
        return Err("no current userspace process");
    }

    let kind = {
        let processes = PROCESSES.lock();
        let process = processes
            .iter()
            .find(|process| process.pid == pid && process.state == ProcessState::Running)
            .ok_or("current process is not runnable")?;
        let index = usize::try_from(fd).map_err(|_| "file descriptor out of range")?;
        process
            .fds
            .get(index)
            .copied()
            .flatten()
            .ok_or("bad file descriptor")?
    };

    match kind {
        FdKind::Stdout | FdKind::Stderr => {
            crate::arch::serial::write_bytes(data);
            Ok(data.len())
        }
        FdKind::Stdin => Err("file descriptor is not writable"),
    }
}

fn load_image(
    image: &ElfImage<'_>,
    address_space: &mut crate::mm::UserAddressSpace,
) -> Result<(), &'static str> {
    if image.entry() >= USER_LIMIT {
        return Err("ELF entry is outside userspace");
    }

    for segment in image.segments() {
        if segment.memory_size == 0 {
            continue;
        }
        if segment.virtual_address >= USER_LIMIT {
            return Err("ELF segment starts outside userspace");
        }
        let segment_end = segment
            .virtual_address
            .checked_add(segment.memory_size)
            .ok_or("ELF segment address overflow")?;
        if segment_end > USER_LIMIT {
            return Err("ELF segment ends outside userspace");
        }

        let page_start = segment.virtual_address & !(PAGE_SIZE - 1);
        let page_end = align_up(segment_end, PAGE_SIZE).ok_or("ELF page range overflow")?;
        let file_end = segment
            .virtual_address
            .checked_add(segment.file_data.len() as u64)
            .ok_or("ELF file segment overflow")?;

        let mut page_address = page_start;
        while page_address < page_end {
            let mut initial = [0u8; PAGE_SIZE as usize];
            let copy_start = page_address.max(segment.virtual_address);
            let copy_end = (page_address + PAGE_SIZE).min(file_end);

            if copy_start < copy_end {
                let source_start = (copy_start - segment.virtual_address) as usize;
                let source_end = (copy_end - segment.virtual_address) as usize;
                let destination = (copy_start - page_address) as usize;
                initial[destination..destination + (source_end - source_start)]
                    .copy_from_slice(&segment.file_data[source_start..source_end]);
            }

            address_space.map_page(page_address, segment.writable, segment.executable, &initial)?;
            page_address += PAGE_SIZE;
        }
    }

    Ok(())
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    value
        .checked_add(alignment - 1)
        .map(|rounded| rounded & !(alignment - 1))
}
