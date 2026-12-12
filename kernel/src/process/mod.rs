use crate::arch::user::{Execution, Exit, Suspension, UserContext};
use crate::compat::linux::elf::Startup;
use crate::security::Credentials;
use alloc::{boxed::Box, string::String, sync::Arc, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use generic_uapi::*;
use kernel_core::vfs::{OpenNode, Owner, Permissions, VfsError};
use kernel_core::{
    elf::ElfImage,
    vm::{self, Access, VmError},
    PAGE_SIZE,
};
use spin::Mutex;

pub mod futex;
mod signal;
pub mod thread;
pub use signal::Delivery;
use signal::SignalState;
use thread::Thread;

const USER_STACK_TOP: u64 = 0x0000_0000_0400_0000;
const USER_LIMIT: u64 = 1u64 << 39;
const MAX_PROCESSES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessState {
    Ready,
    Running,
    Exited,
}

#[derive(Clone)]
enum FdKind {
    Stdin,
    Stdout,
    Stderr,
    File(Arc<OpenFile>),
    PipeReader(Arc<crate::ipc::pipe::Endpoint>),
    PipeWriter(Arc<crate::ipc::pipe::Endpoint>),
    SharedMemory(Arc<crate::mm::SharedMemory>),
}

struct OpenFile {
    node: OpenNode,
    offset: Mutex<usize>,
    flags: u64,
}

struct Process {
    pid: u64,
    parent: u64,
    name: String,
    state: ProcessState,
    entry: u64,
    cr3: u64,
    address_space: Option<crate::mm::UserAddressSpace>,
    stack_top: u64,
    fds: Vec<Option<FdKind>>,
    close_on_exec: [bool; 256],
    credentials: Credentials,
    exit: Option<Exit>,
    signals: SignalState,
    pending_image: Option<Program>,
    threads: Vec<Thread>,
    thread_events: crate::sched::WaitKey,
    group_exit: Option<Exit>,
    child_events: crate::sched::WaitKey,
}

impl Process {
    fn thread(&self, tid: u64) -> Option<&Thread> {
        self.threads.iter().find(|thread| thread.tid == tid)
    }

    fn thread_mut(&mut self, tid: u64) -> Option<&mut Thread> {
        self.threads.iter_mut().find(|thread| thread.tid == tid)
    }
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
static CURRENT_TID: AtomicU64 = AtomicU64::new(0);
static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);
static INIT_TASK_ID: AtomicU64 = AtomicU64::new(0);

pub fn init() {
    KERNEL_ROOT.store(crate::mm::active_address_space().root, Ordering::SeqCst);
}

fn kernel_space() -> crate::mm::AddressSpace {
    crate::mm::AddressSpace {
        root: KERNEL_ROOT.load(Ordering::SeqCst),
    }
}

#[cfg(not(feature = "smoke"))]
pub fn supervise_init() -> Result<u64, &'static str> {
    let (pid, _) = spawn_program(0, "/bin/init", 16).map_err(|_| "failed to start /bin/init")?;
    assert_eq!(pid, 1, "init owns PID 1");
    loop {
        if let Some(exit) = child_exit(0, pid)? {
            reap(0, pid);
            return Ok(exit.status());
        }
        crate::sched::sleep_ticks(1);
    }
}

#[cfg(feature = "smoke")]
pub fn init_probe() {
    let physical_before = crate::mm::stats().physical_free;
    let (pid, task_id) = spawn_program(0, "/bin/init", 1).expect("failed to schedule /bin/init");
    assert_eq!(pid, 1, "init owns PID 1");
    INIT_TASK_ID.store(task_id, Ordering::SeqCst);
    let deadline = crate::arch::timer::ticks() + crate::arch::timer::HZ;
    let exit = loop {
        if let Some(exit) = child_exit(0, pid).expect("scheduled init disappeared") {
            break exit;
        }
        assert!(
            crate::arch::timer::ticks() < deadline,
            "scheduled init did not exit"
        );
        crate::sched::sleep_ticks(1);
    };
    assert!(matches!(exit, Exit::Status(1..)));
    assert_eq!(crate::mm::stats().physical_free, physical_before);
    PROBE_OK.store(true, Ordering::SeqCst);

    let processes = PROCESSES.lock();
    let process = processes.iter().find(|process| process.pid == pid).unwrap();
    let user = crate::arch::user::diagnostics();
    crate::log!("[ok] process released user pages and page tables\n");
    crate::log!(
        "[ok] process address space: kernel CR3={:#x}, pid1 CR3={:#x}, private page-table tree\n",
        kernel_space().root,
        process.cr3
    );
    crate::log!(
        "[ok] userspace scheduler task: pid={} task={} ready->running->exited\n",
        pid,
        task_id
    );
    crate::log!(
        "[ok] userspace ELF /bin/init: entry={:#x}, CPL{}, exit={}\n",
        process.entry,
        user.last_cpl,
        exit.status()
    );
}

fn run_process(tid: u64) {
    let task_id = crate::sched::current_task_id();
    let pid = {
        let processes = PROCESSES.lock();
        processes
            .iter()
            .find(|process| process.thread(tid).is_some())
            .expect("scheduled thread belongs to a process")
            .pid
    };
    let (exit, group) = loop {
        let (entry, stack_top, process_space, saved_context) = {
            let mut processes = PROCESSES.lock();
            let process = processes
                .iter_mut()
                .find(|process| process.pid == pid)
                .expect("scheduled userspace process disappeared");
            process.state = ProcessState::Running;
            let thread = process
                .thread_mut(tid)
                .expect("scheduled thread disappeared");
            thread.task_id = Some(task_id);
            let saved = thread.context.take();
            (
                process.entry,
                process.stack_top,
                process
                    .address_space
                    .as_ref()
                    .expect("process owns its address space")
                    .handle(),
                saved,
            )
        };
        match run_user(pid, tid, entry, stack_top, process_space, saved_context) {
            Execution::Exited(exit) => break (exit, true),
            Execution::ThreadExited(code) => break (Exit::Status(code), false),
            Execution::ReplaceImage => {
                let mut processes = PROCESSES.lock();
                let process = processes
                    .iter_mut()
                    .find(|process| process.pid == pid)
                    .expect("exec process disappeared");
                let program = process
                    .pending_image
                    .take()
                    .expect("exec requires a loaded image");
                for (fd, close) in process.fds.iter_mut().zip(&mut process.close_on_exec) {
                    if core::mem::take(close) {
                        *fd = None;
                    }
                }
                process.signals.exec();
                process.threads.retain(|thread| thread.tid == tid);
                let thread = process.thread_mut(tid).expect("exec thread disappeared");
                thread.signals.exec();
                thread.fs_base = x86_64::VirtAddr::zero();
                process.name = program.name;
                process.entry = program.entry;
                process.stack_top = program.stack_top;
                process.cr3 = program.address_space.handle().root;
                // The old CR3 is inactive after run_user returned to the scheduler.
                process.address_space = Some(program.address_space);
            }
        }
    };
    finish_thread(pid, tid, exit, group);
}

fn finish_thread(pid: u64, tid: u64, exit: Exit, group: bool) {
    let mut processes = PROCESSES.lock();
    let process = processes
        .iter_mut()
        .find(|process| process.pid == pid)
        .expect("userspace process disappeared after exit");
    if group {
        process.group_exit.get_or_insert(exit);
    }
    let thread = process.thread_mut(tid).expect("exiting thread disappeared");
    thread.exit = Some(exit);
    thread.task_id = None;
    thread.signals = signal::ThreadSignals::default();
    crate::sched::wake_waiters(process.thread_events);

    if process.threads.iter().any(|thread| thread.exit.is_none()) {
        if group {
            for task in process.threads.iter().filter_map(|thread| thread.task_id) {
                crate::sched::interrupt_wait(task);
            }
        }
        return;
    }

    let exit = process.group_exit.unwrap_or(exit);
    process.address_space.take();
    process.signals = SignalState::default();
    process.state = ProcessState::Exited;
    process.exit = Some(exit);
    process.fds = Vec::new();
    process.threads = Vec::new();
    let parent = process.parent;
    let adoptive_parent = if pid == 1 { 0 } else { 1 };
    let mut adopted_exited_child = false;
    for child in processes.iter_mut().filter(|process| process.parent == pid) {
        child.parent = adoptive_parent;
        adopted_exited_child |= child.exit.is_some();
    }
    let parent_events = processes
        .iter()
        .find(|process| process.pid == parent)
        .map(|process| process.child_events);
    let adoptive_events = if adopted_exited_child {
        processes
            .iter()
            .find(|process| process.pid == adoptive_parent)
            .map(|process| process.child_events)
    } else {
        None
    };
    drop(processes);
    for queue in [parent_events, adoptive_events].into_iter().flatten() {
        crate::sched::wake_waiters(queue);
    }
    LAST_EXIT.store(exit.status(), Ordering::SeqCst);
}

fn spawn_program(parent: u64, path: &str, stack_pages: u64) -> Result<(u64, u64), u64> {
    let pid = create_process(parent, path, stack_pages, false)?;
    schedule_process(pid)
}

fn schedule_process(pid: u64) -> Result<(u64, u64), u64> {
    if let Some(task) = crate::sched::spawn_process(run_process, pid) {
        return Ok((pid, task));
    }

    let mut processes = PROCESSES.lock();
    let index = processes
        .iter()
        .position(|process| process.pid == pid)
        .unwrap();
    processes.swap_remove(index);
    Err(EAGAIN)
}

pub fn spawn_child(path: &str, flags: u64) -> Result<u64, u64> {
    let parent = current_pid().map_err(|_| EPERM)?;
    if flags & !SPAWN_LINUX_X86_64 != 0 {
        return Err(EINVAL);
    }
    let pid = create_process(parent, path, 16, flags == SPAWN_LINUX_X86_64)?;
    schedule_process(pid).map(|(pid, _)| pid)
}

pub fn fork_current(context: &UserContext) -> Result<u64, u64> {
    let parent_pid = current_pid().map_err(|_| EPERM)?;
    let parent_tid = current_tid()?;
    let pid = {
        let mut processes = PROCESSES.lock();
        if processes.len() >= MAX_PROCESSES {
            return Err(EAGAIN);
        }
        processes.try_reserve(1).map_err(|_| ENOMEM)?;
        let parent = processes
            .iter_mut()
            .find(|process| process.pid == parent_pid)
            .ok_or(EPERM)?;
        let mut name = String::new();
        name.try_reserve_exact(parent.name.len())
            .map_err(|_| ENOMEM)?;
        name.push_str(&parent.name);
        let fds = inherit_fds(&parent.fds).map_err(|_| ENOMEM)?;
        let mut saved_context = Box::try_new(context.clone()).map_err(|_| ENOMEM)?;
        saved_context.set_return_value(0);

        let signals = parent.signals.fork();
        let parent_thread = parent.thread(parent_tid).ok_or(EPERM)?;
        let thread_signals = parent_thread.signals.fork()?;
        let fs_base = parent_thread.fs_base;
        let pid = next_pid().ok_or(EAGAIN)?;
        let mut threads = Vec::new();
        threads.try_reserve_exact(1).map_err(|_| ENOMEM)?;
        let mut thread = Thread::new(pid, Some(saved_context));
        thread.signals = thread_signals;
        thread.fs_base = fs_base;
        threads.push(thread);
        let space = parent
            .address_space
            .as_mut()
            .ok_or(EPERM)?
            .fork()
            .map_err(|_| ENOMEM)?;
        let child = Process {
            pid,
            parent: parent_pid,
            name,
            state: ProcessState::Ready,
            entry: parent.entry,
            cr3: space.handle().root,
            address_space: Some(space),
            stack_top: parent.stack_top,
            fds,
            close_on_exec: parent.close_on_exec,
            credentials: parent.credentials,
            exit: None,
            signals,
            pending_image: None,
            threads,
            thread_events: crate::sched::WaitKey::new(),
            group_exit: None,
            child_events: crate::sched::WaitKey::new(),
        };
        processes.push(child);
        pid
    };
    schedule_process(pid).map(|(pid, _)| pid)
}

pub fn current_pid() -> Result<u64, &'static str> {
    let pid = CURRENT_PID.load(Ordering::SeqCst);
    if pid == 0 {
        return Err("no current userspace process");
    }
    Ok(pid)
}

pub fn current_tid() -> Result<u64, u64> {
    let tid = CURRENT_TID.load(Ordering::SeqCst);
    if tid == 0 {
        Err(EPERM)
    } else {
        Ok(tid)
    }
}

pub fn child_exit(parent: u64, pid: u64) -> Result<Option<Exit>, &'static str> {
    let processes = PROCESSES.lock();
    let child = processes
        .iter()
        .find(|process| process.pid == pid && process.parent == parent)
        .ok_or("no such child process")?;
    Ok(child.exit)
}

pub fn wait_child(parent: u64, pid: u64) -> Result<Option<(u64, Exit)>, &'static str> {
    let processes = PROCESSES.lock();
    let mut children = processes
        .iter()
        .filter(|child| child.parent == parent && (pid == 0 || child.pid == pid))
        .peekable();
    if children.peek().is_none() {
        return Err("no such child process");
    }
    Ok(children.find_map(|child| child.exit.map(|exit| (child.pid, exit))))
}

pub fn reap(parent: u64, pid: u64) {
    let mut processes = PROCESSES.lock();
    if let Some(index) = processes.iter().position(|child| {
        child.parent == parent && child.pid == pid && child.state == ProcessState::Exited
    }) {
        processes.swap_remove(index);
    }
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
        crate::sched::spawn("smoke/user-long", long).expect("long user task");
        crate::sched::spawn("smoke/user-short", short).expect("short user task");
        let deadline = crate::arch::timer::ticks() + 5 * crate::arch::timer::HZ;
        while !LONG_DONE.load(Ordering::SeqCst) {
            assert!(
                crate::arch::timer::ticks() < deadline,
                "user preemption timed out"
            );
            crate::sched::sleep_ticks(1);
        }
        crate::log!("[ok] timer preempted ring 3 and preserved registers and SSE\n");
    }
}

#[cfg(feature = "smoke")]
pub use preemption_smoke::run as preemption_smoke_test;

#[cfg(feature = "smoke")]
pub fn uapi_smoke_test() {
    let processes_before = PROCESSES.lock().len();
    let free_before = crate::mm::stats().physical_free;
    let tasks_before = crate::sched::stats().total;
    assert_eq!(run_program("/bin/uapi-probe", 16), Ok(Exit::Status(0)));
    assert_eq!(PROCESSES.lock().len(), processes_before);
    assert_eq!(crate::mm::stats().physical_free, free_before);
    assert_eq!(crate::sched::stats().total, tasks_before);
}

#[cfg(feature = "smoke")]
fn run_program(path: &str, stack_pages: u64) -> Result<Exit, &'static str> {
    let pid =
        create_process(0, path, stack_pages, false).map_err(|_| "failed to create test process")?;
    run_process(pid);
    let exit = child_exit(0, pid)?.ok_or("process did not exit")?;
    reap(0, pid);
    Ok(exit)
}

struct Program {
    stack_top: u64,
    name: String,
    entry: u64,
    address_space: crate::mm::UserAddressSpace,
}

fn prepare_program(
    name: String,
    stack_pages: u64,
    actor: Owner,
    linux: bool,
) -> Result<Program, u64> {
    let executable = name.split('\0').next().ok_or(EINVAL)?;
    let bytes = crate::fs::read_executable(executable, actor).map_err(fs_error)?;
    let (entry, address_space, stack_top) = load_program(
        &bytes,
        stack_pages,
        linux.then_some(Startup {
            path: executable,
            argv: name.as_bytes(),
            env: b"PATH=/bin\0",
            owner: actor,
        }),
    )
    .map_err(|_| ENOENT)?;
    Ok(Program {
        stack_top,
        name: String::from(executable),
        entry,
        address_space,
    })
}

pub fn validate_executable(bytes: &[u8]) -> Result<(), &'static str> {
    load_program(bytes, 16, None).map(|_| ())
}

fn load_program(
    bytes: &[u8],
    stack_pages: u64,
    linux: Option<Startup>,
) -> Result<(u64, crate::mm::UserAddressSpace, u64), &'static str> {
    const PIE_BASE: u64 = 0x0040_0000;
    const INTERPRETER_BASE: u64 = 0x7000_0000;
    let image = if linux.is_some() {
        ElfImage::parse_linux(bytes)
    } else {
        ElfImage::parse(bytes)
    }
    .map_err(|_| "invalid userspace ELF")?;
    let image_base = if image.position_independent() {
        PIE_BASE
    } else {
        0
    };
    let mut address_space = crate::mm::UserAddressSpace::new(kernel_space())?;
    let mut entry = load_image(&image, image_base, &mut address_space)?;
    let mut interpreter_base = 0;
    if let (Some(startup), Some(path)) = (linux, image.interpreter()) {
        let bytes = crate::fs::read_executable(path, startup.owner)
            .map_err(|_| "cannot read ELF interpreter")?;
        let interpreter = ElfImage::parse_linux(&bytes).map_err(|_| "invalid ELF interpreter")?;
        if !interpreter.position_independent() || interpreter.interpreter().is_some() {
            return Err("unsupported ELF interpreter");
        }
        interpreter_base = INTERPRETER_BASE;
        entry = load_image(&interpreter, interpreter_base, &mut address_space)?;
    } else if image.position_independent() {
        return Err("Linux PIE requires an interpreter");
    }
    let mut stack_top = USER_STACK_TOP;
    for page in 1..=stack_pages {
        if let (1, Some(startup)) = (page, linux) {
            let mut initial = [0; 4096];
            stack_top = crate::compat::linux::elf::stack(
                &image,
                bytes,
                startup,
                image_base,
                interpreter_base,
                USER_STACK_TOP,
                &mut initial,
            )?;
            address_space.map_page(USER_STACK_TOP - PAGE_SIZE, true, false, &initial)?;
            continue;
        }
        address_space.map_page(USER_STACK_TOP - page * PAGE_SIZE, true, false, &[])?;
    }
    Ok((entry, address_space, stack_top))
}

pub fn queue_exec(path: String) -> Result<(), u64> {
    queue_image(path, None)
}

pub fn queue_image(path: String, args: Option<(&[u8], &[u8])>) -> Result<(), u64> {
    let actor = with_current(|process| {
        if process
            .threads
            .iter()
            .filter(|thread| thread.exit.is_none())
            .count()
            > 1
        {
            return Err(EBUSY);
        }
        Ok(process.credentials.file_owner())
    })?;
    let image = if let Some((argv, env)) = args {
        let bytes = crate::fs::read_executable(&path, actor).map_err(fs_error)?;
        let (entry, address_space, stack_top) = load_program(
            &bytes,
            16,
            Some(Startup {
                path: &path,
                argv,
                env,
                owner: actor,
            }),
        )
        .map_err(|_| EINVAL)?;
        Program {
            name: path,
            entry,
            address_space,
            stack_top,
        }
    } else {
        prepare_program(path, 16, actor, false)?
    };
    with_current(|process| {
        process.pending_image = Some(image);
        Ok(())
    })
}

fn create_process(parent: u64, path: &str, stack_pages: u64, linux: bool) -> Result<u64, u64> {
    let credentials = {
        let processes = PROCESSES.lock();
        if processes.len() >= MAX_PROCESSES {
            return Err(EAGAIN);
        }
        if parent == 0 {
            Credentials::default()
        } else {
            processes
                .iter()
                .find(|process| process.pid == parent)
                .ok_or(EPERM)?
                .credentials
        }
    };
    let program = prepare_program(
        String::from(path),
        stack_pages,
        credentials.file_owner(),
        linux,
    )?;
    let process_root = program.address_space.handle().root;
    let mut processes = PROCESSES.lock();
    processes.try_reserve(1).map_err(|_| ENOMEM)?;
    let fds = match processes.iter().find(|process| process.pid == parent) {
        Some(parent) => {
            let mut inherited = inherit_fds(&parent.fds).map_err(|_| ENOMEM)?;
            for (fd, close) in inherited.iter_mut().zip(&parent.close_on_exec) {
                if *close {
                    *fd = None;
                }
            }
            inherited
        }
        None => vec![
            Some(FdKind::Stdin),
            Some(FdKind::Stdout),
            Some(FdKind::Stderr),
        ],
    };
    let pid = next_pid().ok_or(EAGAIN)?;
    let mut threads = Vec::new();
    threads.try_reserve_exact(1).map_err(|_| ENOMEM)?;
    threads.push(Thread::new(pid, None));
    processes.push(Process {
        pid,
        parent,
        name: program.name,
        state: ProcessState::Ready,
        entry: program.entry,
        cr3: process_root,
        address_space: Some(program.address_space),
        stack_top: program.stack_top,
        fds,
        close_on_exec: [false; 256],
        credentials,
        exit: None,
        signals: SignalState::default(),
        pending_image: None,
        threads,
        thread_events: crate::sched::WaitKey::new(),
        group_exit: None,
        child_events: crate::sched::WaitKey::new(),
    });
    Ok(pid)
}

fn inherit_fds(source: &[Option<FdKind>]) -> Result<Vec<Option<FdKind>>, &'static str> {
    let mut fds = Vec::new();
    fds.try_reserve_exact(source.len())
        .map_err(|_| "FD allocation failed")?;
    fds.extend(source.iter().cloned());
    Ok(fds)
}

fn next_pid() -> Option<u64> {
    NEXT_PID
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |pid| {
            (pid < i64::MAX as u64).then_some(pid + 1)
        })
        .ok()
}

fn run_user(
    pid: u64,
    tid: u64,
    entry: u64,
    stack_top: u64,
    user: crate::mm::AddressSpace,
    saved_context: Option<Box<UserContext>>,
) -> Execution {
    fn activate(pid: u64, tid: u64, space: crate::mm::AddressSpace) {
        crate::mm::activate_address_space(space).expect("process CR3 is valid");
        CURRENT_PID.store(pid, Ordering::SeqCst);
        CURRENT_TID.store(tid, Ordering::SeqCst);
    }

    let kernel = kernel_space();
    activate(pid, tid, user);
    let exit = crate::arch::user::enter(entry, stack_top, saved_context, |reason| {
        activate(0, 0, kernel);
        let interrupted = match reason {
            Suspension::Tick => {
                crate::sched::checkpoint();
                false
            }
            Suspension::Pause => {
                crate::sched::sleep_ticks(1);
                false
            }
            Suspension::Wait(key) => crate::sched::wait(key),
        };
        activate(pid, tid, user);
        interrupted
    });
    activate(0, 0, kernel);
    exit
}

pub fn diagnostics() -> Diagnostics {
    let kernel_cr3 = kernel_space().root;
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
            exit_code: process.exit.map(Exit::status),
        })
        .collect()
}

pub fn process_ids() -> Vec<u64> {
    PROCESSES.lock().iter().map(|process| process.pid).collect()
}

pub fn process_status(pid: u64) -> Option<String> {
    let processes = PROCESSES.lock();
    let process = processes.iter().find(|process| process.pid == pid)?;
    Some(alloc::format!(
        "Name:\t{}\nState:\t{:?}\nPid:\t{}\nPPid:\t{}\nUid:\t{}\nGid:\t{}\n",
        process.name,
        process.state,
        process.pid,
        process.parent,
        process.credentials.uid,
        process.credentials.gid,
    ))
}

fn with_current<T>(operation: impl FnOnce(&mut Process) -> Result<T, u64>) -> Result<T, u64> {
    let pid = current_pid().map_err(|_| EBADF)?;
    let mut processes = PROCESSES.lock();
    let process = processes
        .iter_mut()
        .find(|process| process.pid == pid)
        .ok_or(EBADF)?;
    operation(process)
}

fn descriptor(fd: u64) -> Result<FdKind, u64> {
    with_current(|process| {
        process
            .fds
            .get(fd as usize)
            .and_then(|fd| fd.clone())
            .ok_or(EBADF)
    })
}

fn insert_fd(process: &mut Process, fd: FdKind) -> Result<u64, u64> {
    if let Some(index) = process.fds.iter().position(Option::is_none) {
        process.fds[index] = Some(fd);
        return Ok(index as u64);
    }
    if process.fds.len() >= 256 {
        return Err(EMFILE);
    }
    process.fds.try_reserve(1).map_err(|_| EMFILE)?;
    let index = process.fds.len();
    process.fds.push(Some(fd));
    Ok(index as u64)
}

pub fn fs_error(error: VfsError) -> u64 {
    match error {
        VfsError::NotFound => ENOENT,
        VfsError::TooManyLinks => ELOOP,
        VfsError::AlreadyExists => EEXIST,
        VfsError::NameTooLong => ENAMETOOLONG,
        VfsError::Busy => EBUSY,
        VfsError::ReadOnly => EROFS,
        VfsError::PermissionDenied => EPERM,
        VfsError::Unsupported => ENOSYS,
        VfsError::InvalidPath | VfsError::InvalidName | VfsError::NotDirectory => EINVAL,
        _ => EIO,
    }
}

pub fn open_fd(path: &str, flags: u64) -> Result<u64, u64> {
    let write_flags = OPEN_CREATE | OPEN_TRUNCATE | OPEN_APPEND;
    if flags & !(OPEN_READ | OPEN_WRITE | write_flags) != 0
        || flags & (OPEN_READ | OPEN_WRITE) == 0
        || flags & write_flags != 0 && flags & OPEN_WRITE == 0
    {
        return Err(EINVAL);
    }
    let actor = with_current(|process| {
        if process.fds.len() >= 256 && process.fds.iter().all(Option::is_some) {
            return Err(EMFILE);
        }
        if process.fds.iter().all(Option::is_some) {
            process.fds.try_reserve(1).map_err(|_| EMFILE)?;
        }
        Ok(process.credentials.file_owner())
    })?;
    let access = u16::from(flags & OPEN_READ != 0) * Permissions::READ
        | u16::from(flags & OPEN_WRITE != 0) * Permissions::WRITE;
    let node = crate::fs::open(
        path,
        actor,
        access,
        flags & OPEN_CREATE != 0,
        flags & OPEN_TRUNCATE != 0,
    )
    .map_err(fs_error)?;
    let file = FdKind::File(Arc::new(OpenFile {
        node,
        offset: Mutex::new(0),
        flags,
    }));
    with_current(|process| insert_fd(process, file))
}

pub fn fd_metadata(fd: u64) -> Result<kernel_core::vfs::Metadata, u64> {
    let FdKind::File(file) = descriptor(fd)? else {
        return Err(EBADF);
    };
    crate::fs::node_metadata(file.node).map_err(fs_error)
}

pub fn fd_cloexec(fd: u64, set: Option<bool>) -> Result<u64, u64> {
    with_current(|process| {
        let i = fd as usize;
        process.fds.get(i).and_then(Option::as_ref).ok_or(EBADF)?;
        if let Some(close) = set {
            process.close_on_exec[i] = close;
            Ok(0)
        } else {
            Ok(process.close_on_exec[i] as u64)
        }
    })
}

pub fn close_fd(fd: u64) -> Result<u64, u64> {
    with_current(|process| {
        process
            .fds
            .get_mut(fd as usize)
            .and_then(Option::take)
            .ok_or(EBADF)?;
        process.close_on_exec[fd as usize] = false;
        Ok(0)
    })
}

pub fn dup_to(source: u64, target: u64) -> Result<u64, u64> {
    if target >= 256 {
        return Err(EBADF);
    }
    with_current(|process| {
        let fd = process
            .fds
            .get(source as usize)
            .and_then(Clone::clone)
            .ok_or(EBADF)?;
        let len = target as usize + 1;
        if process.fds.len() < len {
            process
                .fds
                .try_reserve(len - process.fds.len())
                .map_err(|_| ENOMEM)?;
            process.fds.resize(len, None);
        }
        if source != target {
            process.close_on_exec[target as usize] = false;
        }
        process.fds[target as usize] = Some(fd);
        Ok(target)
    })
}

pub fn dup_fd(fd: u64) -> Result<u64, u64> {
    let fd = descriptor(fd)?;
    with_current(|process| insert_fd(process, fd))
}

pub fn seek_fd(fd: u64, offset: u64) -> Result<u64, u64> {
    let FdKind::File(file) = descriptor(fd)? else {
        return Err(EBADF);
    };
    if offset > i64::MAX as u64 {
        return Err(EINVAL);
    }
    *file.offset.lock() = offset as usize;
    Ok(offset)
}

pub fn read_fd(fd: u64, buffer: &mut [u8]) -> Result<usize, u64> {
    match descriptor(fd)? {
        FdKind::Stdin => {
            if buffer.is_empty() {
                return Ok(0);
            }
            let input = crate::arch::serial::read_byte();
            #[cfg(feature = "text-console")]
            let input = input.or_else(crate::drivers::gpu::terminal::read);
            buffer[0] = input.ok_or(EAGAIN)?;
            Ok(1)
        }
        FdKind::File(file) => {
            if file.flags & OPEN_READ == 0 {
                return Err(EBADF);
            }
            let mut offset = file.offset.lock();
            let count = crate::fs::read_node(file.node, *offset, buffer).map_err(fs_error)?;
            *offset = offset.checked_add(count).ok_or(EIO)?;
            Ok(count)
        }
        FdKind::PipeReader(reader) => reader.read(buffer),
        _ => Err(EBADF),
    }
}

pub fn read_dir_fd(fd: u64, buffer: &mut [u8]) -> Result<usize, u64> {
    let FdKind::File(file) = descriptor(fd)? else {
        return Err(EBADF);
    };
    if file.flags & OPEN_READ == 0 {
        return Err(EBADF);
    }
    let mut offset = file.offset.lock();
    let entries = crate::fs::node_entries(file.node).map_err(fs_error)?;
    let Some(entry) = entries.get(*offset) else {
        return Ok(0);
    };
    let name = entry.name.as_bytes();
    if name.len() > buffer.len() {
        return Err(E2BIG);
    }
    buffer[..name.len()].copy_from_slice(name);
    *offset += 1;
    Ok(name.len())
}

pub fn write_current_fd(fd: u64, data: &[u8]) -> Result<usize, u64> {
    match descriptor(fd)? {
        FdKind::Stdout | FdKind::Stderr => {
            #[cfg(feature = "text-console")]
            crate::drivers::gpu::terminal::write(data);
            crate::arch::serial::write_bytes(data);
            Ok(data.len())
        }
        FdKind::File(file) => {
            if file.flags & OPEN_WRITE == 0 {
                return Err(EBADF);
            }
            let mut offset = file.offset.lock();
            let (count, next) =
                crate::fs::write_node(file.node, *offset, data, file.flags & OPEN_APPEND != 0)
                    .map_err(fs_error)?;
            *offset = next;
            Ok(count)
        }
        FdKind::PipeWriter(writer) => writer.write(data),
        FdKind::Stdin | FdKind::PipeReader(_) | FdKind::SharedMemory(_) => Err(EBADF),
    }
}

pub fn pipe(flags: u64) -> Result<[u64; 2], u64> {
    if flags & !PIPE_BLOCKING != 0 {
        return Err(EINVAL);
    }
    let (reader, writer) = crate::ipc::pipe::Endpoint::pair(flags & PIPE_BLOCKING != 0)?;
    with_current(|process| {
        let read_fd = insert_fd(process, FdKind::PipeReader(reader))?;
        match insert_fd(process, FdKind::PipeWriter(writer)) {
            Ok(write_fd) => Ok([read_fd, write_fd]),
            Err(error) => {
                process.fds[read_fd as usize] = None;
                Err(error)
            }
        }
    })
}

pub fn syscall_wait_key(number: u64, arg0: u64, arg2: u64) -> Option<crate::sched::WaitKey> {
    match number {
        SYS_READ | SYS_WRITE => match descriptor(arg0).ok()? {
            FdKind::PipeReader(endpoint) | FdKind::PipeWriter(endpoint) => endpoint.wait_key(),
            _ => None,
        },
        SYS_FUTEX_WAIT => futex::key(arg0).ok(),
        SYS_WAIT if arg2 == WAIT_BLOCKING => with_current(|process| Ok(process.child_events)).ok(),
        SYS_THREAD_JOIN if arg2 == WAIT_BLOCKING => {
            with_current(|process| Ok(process.thread_events)).ok()
        }
        _ => None,
    }
}

pub fn send_signal(pid: u64, signal: u64) -> Result<u64, u64> {
    if signal != 0 && !SignalState::supports(signal) {
        return Err(EINVAL);
    }
    let sender = current_pid().map_err(|_| EPERM)?;
    let credentials = with_current(|process| Ok(process.credentials))?;
    let mut processes = PROCESSES.lock();
    let target = processes
        .iter_mut()
        .find(|process| process.pid == pid && process.exit.is_none())
        .ok_or(ENOENT)?;
    credentials.check_signal(target.credentials, sender, pid, signal)?;
    if target.signals.send(signal) {
        for thread in &target.threads {
            if let Some(task) = thread.task_id {
                if target.signals.can_deliver(signal, &thread.signals)
                    && crate::sched::interrupt_wait(task)
                {
                    break;
                }
            }
        }
    }
    Ok(0)
}

pub fn set_signal_action(signal: u64, entry: u64, restorer: u64) -> Result<u64, u64> {
    with_current(|process| process.signals.set_action(signal, entry, restorer))
}

pub fn set_signal_mask(operation: u64, mask: u64) -> Result<u64, u64> {
    let tid = current_tid()?;
    with_current(|process| {
        process
            .thread_mut(tid)
            .ok_or(EPERM)?
            .signals
            .set_mask(operation, mask)
    })
}

pub fn has_pending_signal() -> bool {
    let Ok(tid) = current_tid() else { return false };
    with_current(|process| {
        let thread = process.thread(tid).ok_or(EPERM)?;
        Ok(process.signals.has_pending(&thread.signals))
    })
    .unwrap_or(false)
}

pub fn poll_signal() -> Option<Delivery> {
    let tid = current_tid().ok()?;
    with_current(|process| {
        let thread = process
            .threads
            .iter()
            .find(|thread| thread.tid == tid)
            .ok_or(EPERM)?;
        Ok(process.signals.next(&thread.signals))
    })
    .ok()
    .flatten()
}

pub fn save_signal_context(context: &UserContext, signal: u8) -> Result<(), u64> {
    let tid = current_tid()?;
    with_current(|process| {
        process
            .thread_mut(tid)
            .ok_or(EPERM)?
            .signals
            .save_handler(context, signal)
    })
}

pub fn finish_signal_handler() -> Option<Box<UserContext>> {
    let tid = current_tid().ok()?;
    with_current(|process| {
        Ok(process
            .thread_mut(tid)
            .ok_or(EPERM)?
            .signals
            .finish_handler())
    })
    .ok()
    .flatten()
}

pub fn node_is_open(node: OpenNode) -> bool {
    PROCESSES.lock().iter().any(|process| {
        process
            .fds
            .iter()
            .flatten()
            .any(|descriptor| matches!(descriptor, FdKind::File(file) if file.node == node))
            || process
                .address_space
                .as_ref()
                .is_some_and(|space| space.maps_file(node))
    })
}

pub fn map_file(fd: u64, length: u64, protection: u64) -> Result<u64, u64> {
    let FdKind::File(file) = descriptor(fd)? else {
        return Err(EBADF);
    };
    if file.flags & OPEN_READ == 0 {
        return Err(EBADF);
    }
    let file_length = crate::fs::file_mapping_length(file.node).map_err(fs_error)?;
    if length == 0 || length > file_length {
        return Err(EINVAL);
    }
    with_vm(|space| space.mmap_private(0, length, protection, false, Some((file.node, 0, length))))
}

pub fn map_private_file(
    fd: u64,
    hint: u64,
    length: u64,
    protection: u64,
    offset: u64,
    fixed: bool,
) -> Result<u64, u64> {
    if offset % PAGE_SIZE != 0
        || offset
            .checked_add(length)
            .is_none_or(|end| end > i64::MAX as u64)
    {
        return Err(EINVAL);
    }
    let FdKind::File(file) = descriptor(fd)? else {
        return Err(EBADF);
    };
    if file.flags & OPEN_READ == 0 {
        return Err(EBADF);
    }
    let size = crate::fs::file_mapping_length(file.node).map_err(fs_error)?;
    with_vm(|space| {
        space.mmap_private(
            hint,
            length,
            protection,
            fixed,
            Some((file.node, offset, size)),
        )
    })
}

pub fn create_shared_memory(length: u64) -> Result<u64, u64> {
    let object = crate::mm::SharedMemory::new(length).map_err(vm_error)?;
    with_current(|process| insert_fd(process, FdKind::SharedMemory(object)))
}

pub fn map_shared_memory(fd: u64, hint: u64, protection: u64) -> Result<u64, u64> {
    let FdKind::SharedMemory(object) = descriptor(fd)? else {
        return Err(EBADF);
    };
    with_vm(|space| space.mmap_shared(object, hint, protection))
}

pub fn get_id(group: bool) -> Result<u64, u64> {
    with_current(|process| {
        let id = if group {
            process.credentials.gid
        } else {
            process.credentials.uid
        };
        Ok(id.into())
    })
}

pub fn change_ids(uid: u64, gid: u64) -> Result<u64, u64> {
    with_current(|process| {
        process.credentials.change_ids(uid, gid)?;
        Ok(0)
    })
}

pub fn resolve_copy_on_write(address: u64) -> bool {
    with_vm(|space| space.resolve_copy_on_write(address)).is_ok()
}

pub fn resolve_demand_page(address: u64, access: Access) -> bool {
    let Ok(file) = with_vm(|space| space.file_page(address, access)) else {
        return false;
    };
    if let Some(file) = file {
        // The VFS call happens outside the process table lock. On the bootstrap CPU
        // this kernel path cannot switch tasks before installing the mapping.
        let mut buffer = [0; PAGE_SIZE as usize];
        let length = file.range.len();
        if crate::fs::read_node(file.node, file.range.start, &mut buffer[..length]).is_err() {
            return false;
        }
        with_vm(|space| space.resolve_demand_page(address, access, &buffer[..length])).is_ok()
    } else {
        with_vm(|space| space.resolve_demand_page(address, access, &[])).is_ok()
    }
}

fn vm_error(error: VmError) -> u64 {
    match error {
        VmError::NoSpace | VmError::Unmapped => ENOMEM,
        VmError::Invalid => EINVAL,
    }
}

pub fn with_vm<T>(
    operation: impl FnOnce(&mut crate::mm::UserAddressSpace) -> Result<T, VmError>,
) -> Result<T, u64> {
    with_current(|process| {
        let space = process.address_space.as_mut().ok_or(EINVAL)?;
        operation(space).map_err(vm_error)
    })
}

pub fn current_owner() -> Result<Owner, u64> {
    with_current(|process| Ok(process.credentials.file_owner()))
}

pub fn require_root() -> Result<(), u64> {
    with_current(|process| process.credentials.require_root())
}

fn load_image(
    image: &ElfImage<'_>,
    bias: u64,
    address_space: &mut crate::mm::UserAddressSpace,
) -> Result<u64, &'static str> {
    if !image.segments().iter().any(|segment| {
        segment.executable
            && image.entry() >= segment.virtual_address
            && image.entry() - segment.virtual_address < segment.memory_size
    }) {
        return Err("ELF entry is outside executable segments");
    }

    let mut mapped = 0;
    for segment in image.segments() {
        if segment.writable && segment.executable {
            return Err("writable executable ELF segment");
        }
        if segment.memory_size == 0 {
            continue;
        }
        if segment.alignment > 1 && bias % segment.alignment != 0 {
            return Err("ELF bias alignment");
        }
        let address = segment
            .virtual_address
            .checked_add(bias)
            .ok_or("ELF address overflow")?;
        if address < PAGE_SIZE || address >= USER_LIMIT {
            return Err("ELF segment starts outside userspace");
        }
        let segment_end = address
            .checked_add(segment.memory_size)
            .ok_or("ELF segment address overflow")?;
        if segment_end > USER_LIMIT {
            return Err("ELF segment ends outside userspace");
        }

        if address < vm::MAP_END && segment_end > vm::HEAP_BASE {
            return Err("ELF overlaps reserved dynamic memory");
        }

        let page_start = address & !(PAGE_SIZE - 1);
        let page_end = align_up(segment_end, PAGE_SIZE).ok_or("ELF page range overflow")?;
        mapped += page_end - page_start;
        if mapped > 64 * 1024 * 1024 {
            return Err("ELF mapped size exceeds process limit");
        }
        let file_end = address
            .checked_add(segment.file_data.len() as u64)
            .ok_or("ELF file segment overflow")?;

        let mut page_address = page_start;
        while page_address < page_end {
            let mut initial = [0u8; PAGE_SIZE as usize];
            let copy_start = page_address.max(address);
            let copy_end = (page_address + PAGE_SIZE).min(file_end);

            if copy_start < copy_end {
                let source_start = (copy_start - address) as usize;
                let source_end = (copy_end - address) as usize;
                let destination = (copy_start - page_address) as usize;
                initial[destination..destination + (source_end - source_start)]
                    .copy_from_slice(&segment.file_data[source_start..source_end]);
            }

            address_space.map_page(page_address, segment.writable, segment.executable, &initial)?;
            page_address += PAGE_SIZE;
        }
    }

    image.entry().checked_add(bias).ok_or("ELF entry overflow")
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    value
        .checked_add(alignment - 1)
        .map(|rounded| rounded & !(alignment - 1))
}
