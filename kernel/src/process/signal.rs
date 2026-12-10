use alloc::boxed::Box;
use generic_uapi::{
    EINVAL, ENOMEM, SIGKILL, SIGMASK_BLOCK, SIGMASK_SET, SIGMASK_UNBLOCK, SIGTERM, SIGUSR1, SIGUSR2,
};

use crate::arch::user::UserContext;

#[derive(Clone, Copy, Default)]
enum Action {
    #[default]
    Default,
    Ignore,
    Handler {
        entry: u64,
        restorer: u64,
    },
}

pub enum Delivery {
    Terminate(u8),
    Handler {
        signal: u8,
        entry: u64,
        restorer: u64,
    },
}

struct SavedHandler {
    context: Box<UserContext>,
    mask: u64,
}

#[derive(Default)]
pub(super) struct SignalState {
    pending: u64,
    actions: [Action; SIGTERM as usize + 1],
}

#[derive(Default)]
pub(super) struct ThreadSignals {
    mask: u64,
    handler: Option<SavedHandler>,
}

impl SignalState {
    pub fn supports(signal: u64) -> bool {
        matches!(signal, SIGKILL | SIGTERM | SIGUSR1 | SIGUSR2)
    }

    pub fn fork(&self) -> Self {
        Self {
            pending: 0,
            actions: self.actions,
        }
    }

    pub fn exec(&mut self) {
        for action in &mut self.actions {
            if matches!(action, Action::Handler { .. }) {
                *action = Action::Default;
            }
        }
    }

    pub fn send(&mut self, signal: u64) -> bool {
        if signal == 0 || matches!(self.actions[signal as usize], Action::Ignore) {
            return false;
        }
        let bit = bit(signal);
        self.pending |= bit;
        true
    }

    pub fn set_action(&mut self, signal: u64, entry: u64, restorer: u64) -> Result<u64, u64> {
        if !Self::supports(signal) || signal == SIGKILL {
            return Err(EINVAL);
        }
        let action = match entry {
            0 => Action::Default,
            1 => Action::Ignore,
            entry if is_user_code_address(entry) && is_user_code_address(restorer) => {
                Action::Handler { entry, restorer }
            }
            _ => return Err(EINVAL),
        };
        let old = core::mem::replace(&mut self.actions[signal as usize], action);
        if matches!(action, Action::Ignore) {
            self.pending &= !bit(signal);
        }
        Ok(match old {
            Action::Default => 0,
            Action::Ignore => 1,
            Action::Handler { entry, .. } => entry,
        })
    }

    pub fn can_deliver(&self, signal: u64, thread: &ThreadSignals) -> bool {
        !thread.blocked(signal)
            && match self.actions[signal as usize] {
                Action::Default => true,
                Action::Handler { .. } => thread.handler.is_none(),
                Action::Ignore => false,
            }
    }

    fn next_signal(&self, thread: &ThreadSignals) -> Option<u64> {
        let mut pending = self.pending & !thread.mask;
        while pending != 0 {
            let signal = (pending.trailing_zeros() + 1) as u64;
            if self.can_deliver(signal, thread) {
                return Some(signal);
            }
            pending &= !bit(signal);
        }
        None
    }

    pub fn has_pending(&self, thread: &ThreadSignals) -> bool {
        self.next_signal(thread).is_some()
    }

    pub fn next(&mut self, thread: &ThreadSignals) -> Option<Delivery> {
        let signal = self.next_signal(thread)?;
        self.pending &= !bit(signal);
        match self.actions[signal as usize] {
            Action::Default => Some(Delivery::Terminate(signal as u8)),
            Action::Ignore => None,
            Action::Handler { entry, restorer } => Some(Delivery::Handler {
                signal: signal as u8,
                entry,
                restorer,
            }),
        }
    }
}

impl ThreadSignals {
    pub fn blocked(&self, signal: u64) -> bool {
        self.mask & bit(signal) != 0
    }

    pub fn fork(&self) -> Result<Self, u64> {
        let handler = if let Some(active) = &self.handler {
            Some(SavedHandler {
                context: Box::try_new((*active.context).clone()).map_err(|_| ENOMEM)?,
                mask: active.mask,
            })
        } else {
            None
        };
        Ok(Self {
            mask: self.mask,
            handler,
        })
    }

    pub fn inherit_mask(&self) -> Self {
        Self {
            mask: self.mask,
            handler: None,
        }
    }

    pub fn exec(&mut self) {
        self.handler = None;
    }

    pub fn set_mask(&mut self, operation: u64, mask: u64) -> Result<u64, u64> {
        let old = self.mask;
        let mask = mask & (bit(SIGUSR1) | bit(SIGUSR2) | bit(SIGTERM));
        self.mask = match operation {
            SIGMASK_BLOCK => self.mask | mask,
            SIGMASK_UNBLOCK => self.mask & !mask,
            SIGMASK_SET => mask,
            _ => return Err(EINVAL),
        };
        Ok(old)
    }

    pub fn save_handler(&mut self, context: &UserContext, signal: u8) -> Result<(), u64> {
        let context = Box::try_new(context.clone()).map_err(|_| ENOMEM)?;
        self.handler = Some(SavedHandler {
            context,
            mask: self.mask,
        });
        self.mask |= bit(u64::from(signal));
        Ok(())
    }

    pub fn finish_handler(&mut self) -> Option<Box<UserContext>> {
        let handler = self.handler.take()?;
        self.mask = handler.mask;
        Some(handler.context)
    }
}

fn bit(signal: u64) -> u64 {
    1 << (signal - 1)
}

fn is_user_code_address(address: u64) -> bool {
    (4096..(1 << 39)).contains(&address)
}
