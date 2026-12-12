# Generic VFS

Generic now has a filesystem-independent virtual filesystem namespace and an
in-memory root filesystem.

The design follows the useful separation visible in Linux VFS/namei and ramfs:
pathname handling is not implemented by each filesystem, and filesystem
backends operate on inode-like object identities through a common interface.
The implementation is independent and intentionally much smaller.

## Layers

### VFS namespace

`crates/kernel-core/src/vfs.rs` owns:

- absolute/relative pathname normalization;
- `.` and `..` handling;
- `NAME_MAX` and `PATH_MAX` validation;
- inode metadata and directory entries;
- the `FileSystem` backend trait;
- mount table management;
- component-by-component mount traversal and symbolic link expansion;
- create, lookup, read, write, truncate, directory listing and remove.

The root filesystem is mounted at `/`. Additional filesystem implementations
can be mounted at existing directories without changing shell or future syscall
code.

### ramfs

`RamFs` is the first backend. It provides read-write directories and regular
files entirely in kernel memory.

Each object has a stable inode number. Directories map names to inode numbers;
file contents live in dynamically allocated byte vectors backed by the Generic
kernel heap.

ramfs is volatile: all content disappears on reboot.

## Initial tree

At boot Generic creates:

    /
    /README
    /bin/
    /dev/
    /etc/
      motd
    /home/
    /mnt/
    /tmp/

Before the shell starts, the kernel performs an acceptance check that creates a
temporary directory and file, writes and reads data, stats and lists it, then
removes both objects. Successful boot prints:

    [ok] VFS root=ramfs, 1 mount, pathname/create/read/write/remove

## Shell commands

The framebuffer console now exposes filesystem operations:

    pwd
    cd PATH
    ls [PATH]
    cat PATH
    touch PATH
    mkdir PATH
    write PATH TEXT
    append PATH TEXT
    rm PATH
    stat PATH
    mounts

Relative paths are resolved against the shell's current directory.

Examples:

    generic:/# mkdir home/demo
    generic:/# cd home/demo
    generic:/home/demo# write hello.txt Hello Generic
    generic:/home/demo# cat hello.txt
    Hello Generic
    generic:/home/demo# stat hello.txt

## Symbolic links

RamFs and tmpfs store the UTF-8 target separately from the directory
entry name. An absolute target restarts lookup at the namespace root.
A relative target starts in the containing directory. The walker checks
search permissions before processing each component, including `..`.
It preserves the remaining suffix and follows at most 40 links.
`read_link`, `nofollow` and removal operate on the last entry itself.
A trailing slash requires a directory.

GIR1 record type 4 contains the link target without a terminating NUL.
The packer uses readlink and never traverses a directory symlink.
The unpacker rejects entries nested under an earlier symbolic link.

## Current limits

Symbolic link creation is confined to the memory filesystems. Disk
backends reject creation of this inode type. Hard links, a shared page
cache and writeback remain open. See [storage](STORAGE.md) for the
supported persistent filesystem operations.
