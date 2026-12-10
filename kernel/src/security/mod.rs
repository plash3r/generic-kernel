use generic_uapi::{EINVAL, EPERM};
use kernel_core::vfs::Owner;

#[derive(Clone, Copy, Default)]
pub struct Credentials {
    pub uid: u32,
    pub gid: u32,
}

impl Credentials {
    pub fn file_owner(self) -> Owner {
        Owner {
            uid: self.uid,
            gid: self.gid,
        }
    }

    pub fn require_root(self) -> Result<(), u64> {
        if self.uid == 0 {
            Ok(())
        } else {
            Err(EPERM)
        }
    }

    pub fn change_ids(&mut self, uid: u64, gid: u64) -> Result<(), u64> {
        let uid = u32::try_from(uid).map_err(|_| EINVAL)?;
        let gid = u32::try_from(gid).map_err(|_| EINVAL)?;
        self.require_root()?;
        *self = Self { uid, gid };
        Ok(())
    }

    pub fn check_signal(
        self,
        target: Self,
        sender_pid: u64,
        target_pid: u64,
        signal: u64,
    ) -> Result<(), u64> {
        if (self.uid != 0 && self.uid != target.uid)
            || (target_pid == 1 && sender_pid != 1 && signal != 0)
        {
            return Err(EPERM);
        }
        Ok(())
    }
}
