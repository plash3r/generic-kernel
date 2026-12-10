use alloc::boxed::Box;
use generic_uapi::{ThreadStart, EAGAIN, ECHILD, EFAULT, EINVAL, ENOMEM, EPERM, WAIT_BLOCKING};
use x86_64::VirtAddr;

use super::{current_pid, current_tid, next_pid, run_process, with_current, PROCESSES};
use crate::{
    arch::user::{self, Exit, UserContext},
    sched::{self, TaskId},
};

const MAX_THREADS: usize = 32;

pub(super) struct Thread {
    pub tid: u64,
    pub task_id: Option<TaskId>,
    pub context: Option<Box<UserContext>>,
    pub signals: super::signal::ThreadSignals,
    pub fs_base: VirtAddr,
    pub exit: Option<Exit>,
}

impl Thread {
    pub fn new(tid: u64, context: Option<Box<UserContext>>) -> Self {
        Self {
            tid,
            task_id: None,
            context,
            signals: super::signal::ThreadSignals::default(),
            fs_base: VirtAddr::zero(),
            exit: None,
        }
    }
}

pub fn create(address: u64) -> Result<u64, u64> {
    const SIZE: usize = core::mem::size_of::<ThreadStart>();
    let descriptor = crate::mm::copy_from_user(address, SIZE, SIZE).map_err(|_| EFAULT)?;
    let mut args = descriptor
        .chunks_exact(8)
        .map(|part| u64::from_le_bytes(part.try_into().expect("thread descriptor word")));
    let entry = args.next().expect("thread entry");
    let stack_top = args.next().expect("thread stack");
    let argument = args.next().expect("thread argument");
    let base = args.next().expect("thread FS base");

    if !(4096..(1 << 39)).contains(&entry) || stack_top & 15 != 0 {
        return Err(EINVAL);
    }
    crate::mm::validate_user_execution(entry).map_err(|_| EFAULT)?;
    let stack = stack_top.checked_sub(8).ok_or(EINVAL)?;
    let fs_base = validate_fs_base(base)?;
    let tid = next_pid().ok_or(EAGAIN)?;
    let mut context = UserContext::new(entry, stack);
    context.set_first_argument(argument);
    let mut thread = Thread::new(tid, Some(Box::try_new(context).map_err(|_| ENOMEM)?));
    thread.fs_base = fs_base;
    let caller = current_tid()?;
    with_current(|process| {
        if process.threads.len() >= MAX_THREADS {
            return Err(EAGAIN);
        }
        process.threads.try_reserve(1).map_err(|_| ENOMEM)?;
        thread.signals = process.thread(caller).ok_or(EPERM)?.signals.inherit_mask();
        Ok(())
    })?;
    crate::mm::copy_to_user(stack, &[0; 8], 8).map_err(|_| EFAULT)?;

    let task = sched::spawn_process(run_process, tid).ok_or(EAGAIN)?;
    thread.task_id = Some(task);
    // The bootstrap CPU never schedules another user task inside this syscall.
    with_current(|process| {
        process.threads.push(thread);
        Ok(tid)
    })
}

pub fn join(tid: u64, status: u64, flags: u64) -> Result<u64, u64> {
    if flags & !WAIT_BLOCKING != 0 || current_tid()? == tid {
        return Err(EINVAL);
    }
    let exit = with_current(|process| process.thread(tid).ok_or(ECHILD)?.exit.ok_or(EAGAIN))?;
    crate::mm::copy_to_user(status, &exit.status().to_le_bytes(), 8).map_err(|_| EFAULT)?;
    with_current(|process| {
        let index = process
            .threads
            .iter()
            .position(|thread| thread.tid == tid)
            .ok_or(ECHILD)?;
        process.threads.swap_remove(index);
        Ok(tid)
    })
}

pub fn fs_base() -> VirtAddr {
    let Ok(tid) = current_tid() else {
        return VirtAddr::zero();
    };
    with_current(|process| Ok(process.thread(tid).ok_or(EPERM)?.fs_base))
        .unwrap_or_else(|_| VirtAddr::zero())
}

pub fn set_fs_base(value: u64) -> Result<u64, u64> {
    let base = validate_fs_base(value)?;
    let tid = current_tid()?;
    with_current(|process| {
        process.thread_mut(tid).ok_or(EPERM)?.fs_base = base;
        Ok(())
    })?;
    user::write_user_fs_base(base);
    Ok(0)
}

fn validate_fs_base(value: u64) -> Result<VirtAddr, u64> {
    if value >= 1 << 39 {
        return Err(EINVAL);
    }
    Ok(VirtAddr::new(value))
}

pub fn group_exit() -> Option<Exit> {
    let pid = current_pid().ok()?;
    PROCESSES
        .lock()
        .iter()
        .find(|process| process.pid == pid)?
        .group_exit
}
