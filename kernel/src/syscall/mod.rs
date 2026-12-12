use generic_uapi::*;

const MAX_WRITE_BYTES: usize = 4096;
const DISPLAY_INFO_BYTES: usize = 32;

pub enum Outcome {
    Return(u64),
    Exit(u64),
    ThreadExit(u64),
    Pause,
    ReplaceImage,
    Fork,
    SignalReturn,
    Wait,
}

pub fn dispatch(number: u64, arg0: u64, arg1: u64, arg2: u64) -> Outcome {
    match number {
        SYS_EXIT => Outcome::Exit(arg0),
        SYS_THREAD_EXIT => Outcome::ThreadExit(arg0),
        SYS_FUTEX_WAIT => match crate::process::futex::matches(arg0, arg1) {
            Ok(true) => Outcome::Wait,
            Ok(false) => Outcome::Return(EAGAIN),
            Err(error) => Outcome::Return(error),
        },
        SYS_PAUSE => Outcome::Pause,
        SYS_FORK => Outcome::Fork,
        SYS_SIGRETURN => Outcome::SignalReturn,
        SYS_EXEC => match user_path(arg0, arg1).and_then(crate::process::queue_exec) {
            Ok(()) => Outcome::ReplaceImage,
            Err(error) => Outcome::Return(error),
        },
        _ => {
            let value = dispatch_value(number, arg0, arg1, arg2);
            if value == EAGAIN && crate::process::syscall_wait_key(number, arg0, arg2).is_some() {
                Outcome::Wait
            } else {
                Outcome::Return(value)
            }
        }
    }
}

fn dispatch_value(number: u64, arg0: u64, arg1: u64, arg2: u64) -> u64 {
    match number {
        SYS_TICKS => crate::arch::timer::ticks(),
        SYS_WRITE => {
            let Ok(length) = usize::try_from(arg2) else {
                return E2BIG;
            };
            let data = match crate::mm::copy_from_user(arg1, length, MAX_WRITE_BYTES) {
                Ok(data) => data,
                Err("userspace buffer exceeds syscall limit") => return E2BIG,
                Err(_) => return EFAULT,
            };
            match crate::process::write_current_fd(arg0, &data) {
                Ok(written) => written as u64,
                Err(error) => error,
            }
        }
        SYS_READ | SYS_READDIR => {
            let Ok(length) = usize::try_from(arg2) else {
                return E2BIG;
            };
            if length > MAX_WRITE_BYTES {
                return E2BIG;
            }
            if crate::mm::validate_user_range(arg1, length, true).is_err() {
                return EFAULT;
            }
            let mut buffer = [0; MAX_WRITE_BYTES];
            let result = if number == SYS_READ {
                crate::process::read_fd(arg0, &mut buffer[..length])
            } else {
                crate::process::read_dir_fd(arg0, &mut buffer[..length])
            };
            match result {
                Ok(count) => {
                    if crate::mm::copy_to_user(arg1, &buffer[..count], MAX_WRITE_BYTES).is_err() {
                        return EFAULT;
                    }
                    count as u64
                }
                Err(error) => error,
            }
        }
        SYS_OPEN => match user_path(arg0, arg1) {
            Ok(path) => crate::process::open_fd(&path, arg2).unwrap_or_else(|error| error),
            Err(error) => error,
        },
        SYS_CLOSE => crate::process::close_fd(arg0).unwrap_or_else(|error| error),
        SYS_DUP => crate::process::dup_fd(arg0).unwrap_or_else(|error| error),
        SYS_SEEK => crate::process::seek_fd(arg0, arg1).unwrap_or_else(|error| error),
        SYS_KIND | SYS_MKDIR | SYS_REMOVE | SYS_STAT_PERMISSIONS | SYS_CHMOD | SYS_CHOWN => {
            file_operation(number, arg0, arg1, arg2).unwrap_or_else(|error| error)
        }
        SYS_GET_ID => crate::process::get_id(arg0 != 0).unwrap_or_else(|error| error),
        SYS_SET_IDS => crate::process::change_ids(arg0, arg1).unwrap_or_else(|error| error),
        SYS_MMAP | SYS_MUNMAP | SYS_MPROTECT | SYS_BRK => {
            crate::process::with_vm(|space| match number {
                SYS_MMAP => space.mmap(arg0, arg1, arg2),
                SYS_MUNMAP => space.munmap(arg0, arg1),
                SYS_MPROTECT => space.mprotect(arg0, arg1, arg2),
                _ => space.brk(arg0),
            })
            .unwrap_or_else(|error| error)
        }
        SYS_MMAP_FILE => crate::process::map_file(arg0, arg1, arg2).unwrap_or_else(|error| error),
        SYS_SHM_CREATE => crate::process::create_shared_memory(arg0).unwrap_or_else(|error| error),
        SYS_MMAP_SHARED => {
            crate::process::map_shared_memory(arg0, arg1, arg2).unwrap_or_else(|error| error)
        }
        SYS_PIPE => {
            if crate::mm::validate_user_range(arg0, 16, true).is_err() {
                return EFAULT;
            }
            let [reader, writer] = match crate::process::pipe(arg1) {
                Ok(pair) => pair,
                Err(error) => return error,
            };
            let mut pair = [0; 16];
            pair[..8].copy_from_slice(&reader.to_le_bytes());
            pair[8..].copy_from_slice(&writer.to_le_bytes());
            if crate::mm::copy_to_user(arg0, &pair, 16).is_err() {
                let _ = crate::process::close_fd(reader);
                let _ = crate::process::close_fd(writer);
                return EFAULT;
            }
            0
        }
        SYS_KILL => crate::process::send_signal(arg0, arg1).unwrap_or_else(|error| error),
        SYS_SIGACTION => {
            crate::process::set_signal_action(arg0, arg1, arg2).unwrap_or_else(|error| error)
        }
        SYS_SIGMASK => crate::process::set_signal_mask(arg0, arg1).unwrap_or_else(|error| error),
        SYS_THREAD_CREATE => crate::process::thread::create(arg0).unwrap_or_else(|error| error),
        SYS_THREAD_JOIN => {
            crate::process::thread::join(arg0, arg1, arg2).unwrap_or_else(|error| error)
        }
        SYS_GETTID => crate::process::current_tid().unwrap_or(EPERM),
        SYS_SET_FS_BASE => crate::process::thread::set_fs_base(arg0).unwrap_or_else(|error| error),
        SYS_GET_FS_BASE => crate::process::thread::fs_base().as_u64(),
        SYS_FUTEX_WAKE => crate::process::futex::wake(arg0, arg1).unwrap_or_else(|error| error),
        SYS_GETPID => crate::process::current_pid().unwrap_or(EPERM),
        SYS_POWER => {
            if let Err(error) = crate::process::require_root() {
                return error;
            }
            match arg0 {
                0 => crate::arch::halt(),
                1 => crate::arch::reboot(),
                _ => EINVAL,
            }
        }
        SYS_SPAWN => match user_command(arg0, arg1, arg2 == SPAWN_LINUX_X86_64) {
            Ok(path) => crate::process::spawn_child(&path, arg2).unwrap_or_else(|error| error),
            Err(error) => error,
        },
        SYS_WAIT => {
            if arg2 & !WAIT_BLOCKING != 0 {
                return EINVAL;
            }
            let Ok(parent) = crate::process::current_pid() else {
                return ECHILD;
            };
            let (pid, exit) = match crate::process::wait_child(parent, arg0) {
                Ok(Some(child)) => child,
                Ok(None) => return EAGAIN,
                Err(_) => return ECHILD,
            };
            if crate::mm::copy_to_user(arg1, &exit.status().to_le_bytes(), 8).is_err() {
                return EFAULT;
            }
            crate::process::reap(parent, pid);
            pid
        }
        SYS_DISPLAY_INFO => {
            let Ok(length) = usize::try_from(arg1) else {
                return EINVAL;
            };
            if length < DISPLAY_INFO_BYTES {
                return EINVAL;
            }
            let Some(info) = crate::drivers::gpu::display::info() else {
                return ENODEV;
            };
            let Ok(width) = u32::try_from(info.width) else {
                return EINVAL;
            };
            let Ok(height) = u32::try_from(info.height) else {
                return EINVAL;
            };
            let mut bytes = [0u8; DISPLAY_INFO_BYTES];
            write_u32(&mut bytes, 0, crate::drivers::gpu::display::ABI_VERSION);
            write_u32(&mut bytes, 4, width);
            write_u32(&mut bytes, 8, height);
            write_u32(&mut bytes, 12, width);
            write_u32(&mut bytes, 16, 4);
            write_u32(
                &mut bytes,
                20,
                crate::drivers::gpu::display::SOURCE_FORMAT_XRGB8888,
            );
            write_u32(&mut bytes, 24, info.native_pixel_format);
            if crate::mm::copy_to_user(arg0, &bytes, DISPLAY_INFO_BYTES).is_err() {
                return EFAULT;
            }
            0
        }
        SYS_DISPLAY_PRESENT => {
            if let Err(error) = crate::process::require_root() {
                return error;
            }
            let Ok(length) = usize::try_from(arg1) else {
                return EINVAL;
            };
            match crate::drivers::gpu::display::present_xrgb8888(arg0, length) {
                Ok(()) => 0,
                Err("invalid userspace read buffer") => EFAULT,
                Err(_) => EINVAL,
            }
        }
        SYS_INPUT_FLUSH => {
            if let Err(error) = crate::process::require_root() {
                return error;
            }
            crate::drivers::input::drain();
            0
        }
        SYS_INPUT_POLL => {
            if let Err(error) = crate::process::require_root() {
                return error;
            }
            let Ok(length) = usize::try_from(arg1) else {
                return EINVAL;
            };
            if length < crate::drivers::input::PACKET_BYTES {
                return EINVAL;
            }
            let Some(packet) = crate::drivers::input::poll() else {
                return 0;
            };
            let bytes = packet.encode();
            if crate::mm::copy_to_user(arg0, &bytes, crate::drivers::input::PACKET_BYTES).is_err() {
                return EFAULT;
            }
            1
        }
        _ => ENOSYS,
    }
}

fn file_operation(number: u64, address: u64, size: u64, argument: u64) -> Result<u64, u64> {
    use crate::{fs, process};
    use kernel_core::vfs::{NodeKind, Owner, Permissions};

    let path = user_path(address, size)?;
    let actor = process::current_owner()?;
    match number {
        SYS_MKDIR => fs::mkdir_as(&path, actor),
        SYS_REMOVE => fs::remove_as(&path, actor),
        SYS_CHMOD => {
            if argument > u64::from(Permissions::MODE_MASK) {
                return Err(EINVAL);
            }
            fs::chmod(&path, actor, argument as u16)
        }
        SYS_CHOWN => fs::chown(
            &path,
            actor,
            Owner {
                uid: argument as u32,
                gid: (argument >> 32) as u32,
            },
        ),
        SYS_KIND | SYS_STAT_PERMISSIONS => {
            let metadata = fs::metadata_as(&path, actor).map_err(process::fs_error)?;
            if number == SYS_KIND {
                return Ok(match metadata.kind {
                    NodeKind::File => 1,
                    NodeKind::Directory => 2,
                    NodeKind::Symlink => 3,
                });
            }
            let permissions = metadata.permissions;
            let mut bytes = [0; core::mem::size_of::<FilePermissions>()];
            bytes[..4].copy_from_slice(&permissions.owner.uid.to_le_bytes());
            bytes[4..8].copy_from_slice(&permissions.owner.gid.to_le_bytes());
            bytes[8..].copy_from_slice(&u32::from(permissions.mode).to_le_bytes());
            crate::mm::copy_to_user(argument, &bytes, bytes.len()).map_err(|_| EFAULT)?;
            return Ok(0);
        }
        _ => unreachable!("not a filesystem syscall"),
    }
    .map_err(process::fs_error)?;
    Ok(0)
}

fn user_path(address: u64, size: u64) -> Result<alloc::string::String, u64> {
    user_command(address, size, false)
}

fn user_command(address: u64, size: u64, arguments: bool) -> Result<alloc::string::String, u64> {
    let len = usize::try_from(size).map_err(|_| E2BIG)?;
    if len == 0 || len > 1024 {
        return Err(EINVAL);
    }
    let bytes = crate::mm::copy_from_user(address, len, 1024).map_err(|_| EFAULT)?;
    let path = alloc::string::String::from_utf8(bytes).map_err(|_| EINVAL)?;
    if !path.starts_with('/') || (!arguments && path.contains('\0')) {
        return Err(EINVAL);
    }
    Ok(path)
}

fn write_u32(bytes: &mut [u8; DISPLAY_INFO_BYTES], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
