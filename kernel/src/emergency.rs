use crate::{arch, log};

pub fn run() -> ! {
    log!("Emergency console: status, reboot, halt\n");
    let mut command = [0u8; 16];
    let mut length = 0;
    let mut overflow = false;
    loop {
        let Some(byte) = arch::serial::read_byte() else {
            crate::sched::sleep_ticks(1);
            continue;
        };
        match byte {
            b'\r' | b'\n' => {
                arch::serial::write_bytes(b"\r\n");
                match &command[..length] {
                    b"status" if !overflow => log!(
                        "ticks={} free_memory={} bytes\n",
                        arch::timer::ticks(),
                        crate::mm::stats().physical_free,
                    ),
                    b"reboot" if !overflow => arch::reboot(),
                    b"halt" if !overflow => arch::halt(),
                    b"" if !overflow => {}
                    _ => log!("Commands: status, reboot, halt\n"),
                }
                length = 0;
                overflow = false;
            }
            8 | 127 if length > 0 && !overflow => {
                length -= 1;
                arch::serial::write_bytes(b"\x08 \x08");
            }
            b' '..=b'~' if length < command.len() => {
                command[length] = byte;
                length += 1;
                arch::serial::write_bytes(&[byte]);
            }
            b' '..=b'~' => overflow = true,
            _ => {}
        }
    }
}
