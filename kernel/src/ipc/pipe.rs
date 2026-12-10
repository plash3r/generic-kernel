use alloc::{collections::VecDeque, sync::Arc};
use generic_uapi::{EAGAIN, ENOMEM, EPIPE};
use spin::Mutex;

use crate::sched::{self, WaitKey};

const CAPACITY: usize = 4096;

struct State {
    bytes: VecDeque<u8>,
    reader_open: bool,
    writer_open: bool,
    reads: WaitKey,
    writes: WaitKey,
}

pub enum Direction {
    Read,
    Write,
}

pub struct Endpoint {
    state: Arc<Mutex<State>>,
    direction: Direction,
    blocking: bool,
}

impl Endpoint {
    pub fn pair(blocking: bool) -> Result<(Arc<Self>, Arc<Self>), u64> {
        let mut bytes = VecDeque::new();
        bytes.try_reserve_exact(CAPACITY).map_err(|_| ENOMEM)?;
        let state = Arc::try_new(Mutex::new(State {
            bytes,
            reader_open: true,
            writer_open: true,
            reads: WaitKey::new(),
            writes: WaitKey::new(),
        }))
        .map_err(|_| ENOMEM)?;
        let reader = Arc::try_new(Self {
            state: Arc::clone(&state),
            direction: Direction::Read,
            blocking,
        })
        .map_err(|_| ENOMEM)?;
        let writer = Arc::try_new(Self {
            state,
            direction: Direction::Write,
            blocking,
        })
        .map_err(|_| ENOMEM)?;
        Ok((reader, writer))
    }

    pub fn wait_key(&self) -> Option<WaitKey> {
        if !self.blocking {
            return None;
        }
        let state = self.state.lock();
        Some(match self.direction {
            Direction::Read => state.reads,
            Direction::Write => state.writes,
        })
    }

    pub fn read(&self, buffer: &mut [u8]) -> Result<usize, u64> {
        let mut state = self.state.lock();
        if buffer.is_empty() {
            return Ok(0);
        }
        let count = buffer.len().min(state.bytes.len());
        if count == 0 && state.writer_open {
            return Err(EAGAIN);
        }
        for (byte, value) in buffer[..count].iter_mut().zip(state.bytes.drain(..count)) {
            *byte = value;
        }
        let wake = state.writes;
        drop(state);
        if self.blocking && count != 0 {
            sched::wake_waiters(wake);
        }
        Ok(count)
    }

    pub fn write(&self, bytes: &[u8]) -> Result<usize, u64> {
        let mut state = self.state.lock();
        if bytes.is_empty() {
            return Ok(0);
        }
        if !state.reader_open {
            return Err(EPIPE);
        }
        if bytes.len() > CAPACITY - state.bytes.len() {
            return Err(EAGAIN);
        }
        state.bytes.extend(bytes.iter().copied());
        let wake = state.reads;
        drop(state);
        if self.blocking {
            sched::wake_waiters(wake);
        }
        Ok(bytes.len())
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let mut state = self.state.lock();
        let wake = match self.direction {
            Direction::Read => {
                state.reader_open = false;
                state.writes
            }
            Direction::Write => {
                state.writer_open = false;
                state.reads
            }
        };
        drop(state);
        if self.blocking {
            sched::wake_waiters(wake);
        }
    }
}
