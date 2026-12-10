use generic_uapi::{EFAULT, EINVAL};

use crate::sched::{self, WaitKey};

pub fn key(address: u64) -> Result<WaitKey, u64> {
    Ok(WaitKey::Futex {
        pid: super::current_pid().map_err(|_| EFAULT)?,
        address,
    })
}

fn validate_word(address: u64) -> Result<(), u64> {
    if address % core::mem::align_of::<u32>() as u64 != 0 {
        return Err(EINVAL);
    }
    crate::mm::validate_user_range(address, core::mem::size_of::<u32>(), false).map_err(|_| EFAULT)
}

pub fn matches(address: u64, expected: u64) -> Result<bool, u64> {
    let expected = u32::try_from(expected).map_err(|_| EINVAL)?;
    validate_word(address)?;
    // SAFETY: the aligned word lies in readable user memory in the active
    // address space. A syscall and its transition into the scheduler's wait state
    // cannot run concurrently with another thread on the bootstrap CPU.
    let value = unsafe { (address as *const u32).read_volatile() };
    Ok(value == expected)
}

pub fn wake(address: u64, limit: u64) -> Result<u64, u64> {
    validate_word(address)?;
    Ok(sched::wake_waiters_up_to(key(address)?, limit as usize) as u64)
}
