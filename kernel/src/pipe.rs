use alloc::{collections::VecDeque, sync::Arc};
use generic_uapi::{EAGAIN, ENOMEM, EPIPE};
use spin::Mutex;

const CAPACITY: usize = 4096;

struct State {
    bytes: VecDeque<u8>,
    reader_open: bool,
    writer_open: bool,
}

pub enum Direction {
    Read,
    Write,
}

pub struct Endpoint {
    state: Arc<Mutex<State>>,
    direction: Direction,
}

impl Endpoint {
    pub fn pair() -> Result<(Arc<Self>, Arc<Self>), u64> {
        let mut bytes = VecDeque::new();
        bytes.try_reserve_exact(CAPACITY).map_err(|_| ENOMEM)?;
        let state = Arc::new(Mutex::new(State {
            bytes,
            reader_open: true,
            writer_open: true,
        }));
        let reader = Arc::new(Self {
            state: Arc::clone(&state),
            direction: Direction::Read,
        });
        let writer = Arc::new(Self {
            state,
            direction: Direction::Write,
        });
        Ok((reader, writer))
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
        Ok(bytes.len())
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let mut state = self.state.lock();
        match self.direction {
            Direction::Read => state.reader_open = false,
            Direction::Write => state.writer_open = false,
        }
    }
}
