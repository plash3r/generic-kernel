#![no_std]
#![no_main]

use generic_system::*;

const PATH_CAPACITY: usize = 1024;

core::arch::global_asm!(".global _start", "_start:", "call generic_main", "ud2",);

#[no_mangle]
extern "C" fn generic_main() -> ! {
    print(b"GENERIC USER: shell ready\r\n");
    let mut cwd = [0; PATH_CAPACITY];
    cwd[0] = b'/';
    let mut cwd_len = 1;
    #[cfg(feature = "alpine-demo")]
    {
        for command in [
            "busybox pwd --help",
            "busybox uname -srm",
            "busybox cat /proc/version",
            "busybox cat /etc/alpine-release",
            "busybox cat /proc/self/status",
            "ash echo generic | busybox cat",
        ] {
            print(b"\r\ngeneric:/# ");
            print(command.as_bytes());
            print(b"\r\n");
            execute(command, &mut cwd, &mut cwd_len);
        }
        print(b"\r\nUse busybox <applet> or ash <command> to run Linux programs.\r\n");
    }
    let mut line = [0; 512];
    loop {
        print(b"generic:");
        print(&cwd[..cwd_len]);
        print(b"# ");
        let count = read_line(&mut line);
        if let Ok(command) = core::str::from_utf8(&line[..count]) {
            execute(command.trim(), &mut cwd, &mut cwd_len);
        }
    }
}

fn read_line(buffer: &mut [u8]) -> usize {
    let mut count = 0;
    let mut overflow = false;
    loop {
        let mut byte = [0];
        if read(SYS_READ, 0, &mut byte) != 1 {
            pause();
            continue;
        }
        match byte[0] {
            b'\r' | b'\n' => {
                print(b"\r\n");
                if overflow {
                    print(b"generic: command too long\r\n");
                    return 0;
                }
                return count;
            }
            8 | 127 if count > 0 && !overflow => {
                count -= 1;
                print(b"\x08 \x08");
            }
            b' '..=b'~' if count < buffer.len() => {
                buffer[count] = byte[0];
                count += 1;
                print(&byte);
            }
            b' '..=b'~' => overflow = true,
            _ => {}
        }
    }
}

fn execute(line: &str, cwd: &mut [u8; PATH_CAPACITY], cwd_len: &mut usize) {
    let (command, args) = line.split_once(' ').unwrap_or((line, ""));
    let args = args.trim_start();
    match command {
        "" => return,
        "help" => print(b"help echo clear uname version whoami cd pwd ls cat mkdir touch rm write append stat chmod chown exec busybox ash reboot halt exit\r\n"),
        "busybox" | "ash" => linux_command(command, args),
        "echo" => {
            print(args.as_bytes());
            print(b"\r\n");
        }
        "clear" => print(b"\x1b[2J\x1b[H"),
        "uname" | "version" => print(b"Generic x86_64\r\n"),
        "whoami" => {
            let uid = call(SYS_GET_ID, 0, 0, 0);
            if uid == 0 {
                print(b"root");
            } else {
                print_decimal(uid);
            }
            print(b"\r\n");
        }
        "pwd" => {
            print(&cwd[..*cwd_len]);
            print(b"\r\n");
        }
        "reboot" => report(call(SYS_POWER, 1, 0, 0)),
        "halt" | "shutdown" => report(call(SYS_POWER, 0, 0, 0)),
        "exit" => exit(0),
        "exec" => {
            let mut path = [0; PATH_CAPACITY];
            match normalize(&cwd[..*cwd_len], args.as_bytes(), &mut path) {
                Some(length) if !args.is_empty() => report(path_call(SYS_EXEC, &path[..length], 0)),
                _ => print(b"generic: invalid executable path\r\n"),
            }
        }
        "stat" | "chmod" | "chown" => file_permissions(command, args, &cwd[..*cwd_len]),
        "cd" | "ls" | "cat" | "mkdir" | "touch" | "rm" | "write" | "append" => {
            let (argument, text) = match command {
                "write" | "append" => args.split_once(' ').unwrap_or((args, "")),
                _ => (args, ""),
            };
            let argument = match (command, argument) {
                ("cd", "") => "/",
                ("ls", "") => ".",
                (_, "") => {
                    print(b"generic: path required\r\n");
                    return;
                }
                (_, value) => value,
            };
            let mut path = [0; PATH_CAPACITY];
            let Some(len) = normalize(&cwd[..*cwd_len], argument.as_bytes(), &mut path) else {
                print(b"generic: path too long\r\n");
                return;
            };
            let path = &path[..len];
            match command {
                "cd" => {
                    if path_call(SYS_KIND, path, 0) == 2 {
                        cwd[..len].copy_from_slice(path);
                        *cwd_len = len;
                    } else {
                        print(b"generic: not a directory\r\n");
                    }
                }
                "ls" => display(path, SYS_READDIR),
                "cat" => display(path, SYS_READ),
                "mkdir" => report(path_call(SYS_MKDIR, path, 0)),
                "rm" => report(path_call(SYS_REMOVE, path, 0)),
                _ => {
                    let flags = match command {
                        "write" => OPEN_TRUNCATE,
                        "append" => OPEN_APPEND,
                        _ => 0,
                    };
                    let fd = path_call(SYS_OPEN, path, OPEN_WRITE | OPEN_CREATE | flags);
                    if is_error(fd) {
                        report(fd);
                    } else {
                        if command != "touch" {
                            report(write(fd, text.as_bytes()));
                        }
                        release_fd(fd);
                    }
                }
            }
        }
        _ => print(b"generic: unknown command\r\n"),
    }
}

fn linux_command(command: &str, args: &str) {
    let mut buffer = [0; PATH_CAPACITY];
    let executable = b"/bin/busybox";
    let mut len = executable.len();
    buffer[..len].copy_from_slice(executable);
    let shell_args = ["sh", "-c", args];
    let mut words = args.split_ascii_whitespace();
    let mut shell_words = shell_args.into_iter();
    let arguments: &mut dyn Iterator<Item = &str> = if command == "ash" {
        &mut shell_words
    } else {
        &mut words
    };
    for word in arguments {
        let end = len + 1 + word.len();
        if end > buffer.len() {
            print(b"generic: arguments too long\r\n");
            return;
        }
        buffer[len + 1..end].copy_from_slice(word.as_bytes());
        len = end;
    }
    let child = path_call(SYS_SPAWN, &buffer[..len], SPAWN_LINUX_X86_64);
    if is_error(child) {
        report(child);
        return;
    }
    let mut status = 0u64;
    let waited = call(
        SYS_WAIT,
        child,
        &mut status as *mut u64 as u64,
        WAIT_BLOCKING,
    );
    if waited != child {
        report(waited);
    } else if status != 0 {
        print(b"generic: exit status ");
        print_decimal(status);
        print(b"\r\n");
    }
}

fn file_permissions(command: &str, args: &str, cwd: &[u8]) {
    let (path, operation, value) = match command {
        "stat" => (args, SYS_STAT_PERMISSIONS, 0),
        "chmod" => {
            let Some((mode, path)) = args.split_once(' ') else {
                print(b"usage: chmod MODE PATH\r\n");
                return;
            };
            let Ok(mode) = u16::from_str_radix(mode, 8) else {
                print(b"generic: invalid mode\r\n");
                return;
            };
            (path.trim_start(), SYS_CHMOD, u64::from(mode))
        }
        "chown" => {
            let Some((owner, path)) = args.split_once(' ') else {
                print(b"usage: chown UID:GID PATH\r\n");
                return;
            };
            let Some((uid, gid)) = owner.split_once(':') else {
                print(b"generic: expected numeric UID:GID\r\n");
                return;
            };
            let (Ok(uid), Ok(gid)) = (uid.parse::<u32>(), gid.parse::<u32>()) else {
                print(b"generic: expected numeric UID:GID\r\n");
                return;
            };
            (path.trim_start(), SYS_CHOWN, pack_owner(uid, gid))
        }
        _ => unreachable!(),
    };
    let mut buffer = [0; PATH_CAPACITY];
    let Some(len) = normalize(cwd, path.as_bytes(), &mut buffer).filter(|_| !path.is_empty())
    else {
        print(b"generic: path required or too long\r\n");
        return;
    };
    let path = &buffer[..len];
    if operation != SYS_STAT_PERMISSIONS {
        report(path_call(operation, path, value));
        return;
    }

    let mut permissions = FilePermissions::default();
    let result = path_call(
        operation,
        path,
        &mut permissions as *mut FilePermissions as u64,
    );
    if is_error(result) {
        report(result);
        return;
    }
    print(b"uid=");
    print_decimal(u64::from(permissions.uid));
    print(b" gid=");
    print_decimal(u64::from(permissions.gid));
    print(b" mode=");
    print(&[6, 3, 0].map(|shift| b'0' + ((permissions.mode >> shift) & 7) as u8));
    print(b"\r\n");
}

fn normalize(cwd: &[u8], path: &[u8], output: &mut [u8]) -> Option<usize> {
    output[0] = b'/';
    let mut length = 1;
    if !path.starts_with(b"/") {
        length = cwd.len();
        output[..length].copy_from_slice(cwd);
    }
    for component in path.split(|&byte| byte == b'/') {
        match component {
            b"" | b"." => {}
            b".." => {
                length = output[..length]
                    .iter()
                    .rposition(|&byte| byte == b'/')
                    .unwrap_or(0)
                    .max(1);
            }
            name => {
                let separator = usize::from(length > 1);
                let end = length + separator + name.len();
                if end > output.len() {
                    return None;
                }
                if separator != 0 {
                    output[length] = b'/';
                }
                output[length + separator..end].copy_from_slice(name);
                length = end;
            }
        }
    }
    Some(length)
}

fn display(path: &[u8], operation: u64) {
    let fd = path_call(SYS_OPEN, path, OPEN_READ);
    if is_error(fd) {
        report(fd);
        return;
    }
    let mut buffer = [0u8; 1024];
    loop {
        let count = read(operation, fd, &mut buffer);
        if count == 0 || is_error(count) {
            report(count);
            break;
        }
        print(&buffer[..count as usize]);
        if operation == SYS_READDIR {
            print(b"\r\n");
        }
    }
    release_fd(fd);
}

fn report(result: u64) {
    let error = match result {
        ENOENT => b"generic: path not found\r\n".as_slice(),
        EPERM => b"generic: permission denied\r\n",
        EBUSY => b"generic: file is in use\r\n",
        _ if is_error(result) => b"generic: operation failed\r\n",
        _ => return,
    };
    print(error);
}

fn print_decimal(mut value: u64) {
    let mut bytes = [0; 20];
    let mut offset = bytes.len();
    loop {
        offset -= 1;
        bytes[offset] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    print(&bytes[offset..]);
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    print(b"GENERIC USER: shell panic\r\n");
    exit(1);
}
