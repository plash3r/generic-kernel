//! Single foreground text console for the optional console image.
use super::framebuffer::{Console, FontPreset};
use crate::drivers::input::keyboard::{Key, Keyboard};
use bootloader_api::info::FrameBuffer;
use spin::Mutex;

static SCREEN: Mutex<Option<Console<'static>>> = Mutex::new(None);
static KEYBOARD: Mutex<Keyboard> = Mutex::new(Keyboard::new());

pub fn init(frame: FrameBuffer) {
    let info = frame.info();
    let mut screen = Console::from_buffer(frame.into_buffer(), info);
    screen.set_font_preset(FontPreset::Noto20);
    screen.set_accent_color();
    for byte in concat!(
        "Generic Kernel  ",
        env!("CARGO_PKG_VERSION"),
        "    x86_64    |    System console\n\n"
    )
    .bytes()
    {
        screen.write_byte(byte);
    }
    screen.set_default_color();
    *SCREEN.lock() = Some(screen);
}

pub fn write(bytes: &[u8]) {
    let mut guard = SCREEN.lock();
    if let Some(screen) = guard.as_mut() {
        for &byte in bytes {
            if byte == 8 {
                screen.backspace();
            } else {
                screen.write_byte(byte);
            }
        }
    }
}

pub fn read() -> Option<u8> {
    match KEYBOARD.lock().poll_key()? {
        Key::Char(byte) => Some(byte),
        Key::Enter => Some(b'\r'),
        Key::Backspace => Some(8),
        Key::Tab => Some(b'\t'),
        _ => None,
    }
}
