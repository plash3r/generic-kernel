# Generic storage stack

Generic now has a layered storage path:

1. kernel_core::block::BlockDevice — synchronous 512-byte sector interface.
2. x86_64 legacy virtio-blk PCI driver — DMA-backed queue with polling completion.
3. GenericFS — persistent filesystem backend implementing the VFS filesystem trait.
4. VFS mount table — GenericFS can be mounted from an entire device or a GPT/MBR partition. In a standard boot, the first GenericFS volume mounts at `/mnt` and subsequent volumes mount below `/vol` by partition number. A separate boot image can select an explicit device or partition as the root.
5. initramfs — build-generated read-only boot payload unpacked into the root ramfs.

## GenericFS disk format

GenericFS is intentionally small and independent of the device driver. The
on-disk layout uses:

- sector 0: superblock and format/version metadata;
- fixed inode table;
- contiguous file extents in the remaining sectors.

Directories are represented by parent inode IDs and names. Regular files store
a byte length plus their contiguous data extent. Removing a file releases its
extent implicitly because free-space discovery scans live inode extents.

The formatter creates version 2. It retains the version 1 signature and layout,
sets the superblock version to 2, and uses three little-endian 32-bit words in
each inode for UID, GID and mode at offsets 96, 100 and 104. Mode stores the
ordinary owner, group and other read, write and execute bits. Version 1 disks
remain readable and writable with effective ownership `0:0` and mode `0755`.
An attempt to change ownership or mode on version 1 returns `ENOSYS`.
Version 1 volumes retain their format across mounts. Use a newly formatted
image and copy files to migrate.

## FAT32 data volumes

Generic can mount a FAT32 volume from an entire VirtIO device or a GPT/MBR
partition. It reads and creates VFAT long names and 8.3 aliases, looks up names
case-insensitively, and supports file reads, writes, zero-filled growth,
truncation, directory creation, listing and removal. The boot path probes
existing metadata. Linux tools can format or populate a volume before boot.
The persistent system root still uses GenericFS.

FAT32 volumes use 512-byte logical sectors and clusters up to 32 KiB.
The filesystem presents fixed root ownership and synthetic access modes.
Chain indexes are limited to 65,536 clusters per file or directory under the
current kernel heap budget. Directory listings and short-name indexes have a
256 KiB working budget. FAT32 updates are synchronous and unjournaled.

## ext2 data volumes

Classic ext2 volumes can be mounted on a whole VirtIO device or a GPT/MBR
partition. Generic supports regular files and directories, sparse reads and
writes, truncation, removal and persistent UID, GID and access modes. The
backend uses direct and up to triple-indirect block pointers with 1, 2 or 4 KiB
blocks over 512-byte sectors.

The ext2 backend stages each mutation before writing sectors. A failed
allocation leaves the image unchanged. A detected I/O failure during a
commit blocks further writes and leaves an unclean volume for `e2fsck`.
Unclean volumes mount read-only. Staging is bounded to 256 KiB of sectors per
mutation. Sector commits are unjournaled.

Indexed directories can be traversed. Directory edits require linear
directories. Inodes with external ACLs and unsupported types such as
symlinks are outside the current backend. Volumes with unsupported feature
bits are rejected at mount. The shared driver also supports ext4 with
up to four initialized inline extents per inode and 32-bit block addresses.
External extent nodes and unwritten runs are unsupported.

## Experimental ext4 data volumes

The ext driver supports a restricted 32-bit ext4 profile. The QEMU test
creates fresh disposable images with the following feature selection.

```sh
mke2fs -t ext4 -O none,extent,filetype,sparse_super,large_file,has_journal
```

This profile uses linear directories, 1, 2 or 4 KiB blocks and a single
contiguous internal journal in inode 8. The driver logs full blocks before
publishing the transaction, writes the home sectors, advances the sequence
and clears the recovery flag. On mount it stages a committed transaction
before applying it. A missing commit discards only the unfinished tail. Replay
supports JBD2 v2 with 32-bit tags, escape handling, wraparound and chains
of transactions with multiple descriptors. It rejects revokes, optional journal features and
superblock changes beyond free counts in the first sector. The entire replay scan
is limited to 256 KiB of logged payloads and one ring traversal. Generic
writes one descriptor per transaction.

This is for disposable test volumes. The synchronous device interface has
no explicit cache flush barrier, so physical power-loss durability is
unverified. Default modern ext4 features such as metadata checksums, flex_bg
and 64-bit descriptors are unsupported. Use Linux tools for those volumes.

Run `bash tests/ext4_smoke.sh` after the smoke build. The test puts the
expected marker only in the second debugfs transaction, boots twice, checks
the second boot leaves the image unchanged, exports the guest file and
runs `e2fsck -fn` for each block size.

## virtio-blk

The x86_64 driver discovers the transitional virtio block PCI device through
PCI configuration mechanism #1. It negotiates the mandatory legacy feature
set, allocates virtqueue and request buffers directly from the PMM as DMA
pages, and issues synchronous single-sector requests.

The transport polls for completion. The BlockDevice interface permits a
future transport to handle completion with interrupts.

## initramfs

The userspace build packages PID 1, the shell, boot documentation and optional
GUI into a GIR1 archive. The default boot unpacks it into ramfs. The opt-in
persistent-root boot adds a GIRR header with a four-byte little-endian selector
before that same fallback archive. Selector zero means the whole VirtIO disk.
A positive selector refers to the discovered GPT or MBR partition number.

## Running with persistent storage

Create a 16 MiB data disk:

    bash scripts/storage.sh create

Then boot with it attached:

    python3 scripts/run.py --storage --graphical

Files written below /mnt are stored on build/generic-storage.img and survive VM
restarts. Root ramfs files outside /mnt are rebuilt from initramfs every boot.

Format a new image outside the kernel:

    tools/mkfs.genericfs build/data.img --size-bytes 16777216

The formatter refuses to overwrite an existing image unless invoked with
`--force`. That flag formats an existing regular file at its current size.
Raw block devices and symbolic links are rejected. Formatting replaces the
filesystem metadata. It does not securely erase old data.

At boot, GenericFS mounting only reads metadata. An unrecognized or invalid
volume is skipped, leaving the initramfs available.

## Running with a persistent root

    bash scripts/rootfs.sh create
    bash scripts/rootfs.sh boot
    python3 scripts/run.py --rootfs

The create command seeds a new GenericFS image from the release userspace
archive. The boot command builds the boot image separately and accepts an
optional partition number. Use `--storage-image` to attach a partitioned
disk. Root selection checks the filesystem, mount directories and executable
images before publishing the root. The fallback stays available if these
checks fail. If PID 1 exits, recovery proceeds through the emergency console.

## Acceptance test

Create an isolated image with a known fixture file. A smoke-only userspace
program writes a marker after checking the fixture and reads that marker on the
second boot:

    bash scripts/storage.sh fixture 16M
    python3 scripts/run.py --smoke --storage-image build/generic-storage-fixture.img --expect-storage fixture
    python3 scripts/run.py --smoke --storage-image build/generic-storage-fixture.img --expect-storage recovered

CI also reads the same fixture from bounded MBR and GPT partitions. The FAT32
test formats a volume with `mkfs.fat`, writes a seed file with `mcopy` and
checks the data written by Generic with `mtype` and `fsck.fat -n`. It also
boots with the same volume inside GPT and MBR partitions. QEMU uses a snapshot
of the matching OVMF variables template so UEFI settings stay off the data
disk. Set `OVMF_VARS` when the template is stored outside the firmware directory.
The ext2 test imports files from `debugfs`, exercises sparse file writes and
ownership in QEMU, then checks the result with `debugfs` and `e2fsck -fn`.
Boots that only read the fixture and boots with rejected ext4 images are
verified by hash. It boots the normal image with blank and unknown writable disks attached
and compares their SHA-256 hashes before and after boot. Persistent-root
checks boot raw, MBR and GPT images, recover file contents and access modes
after reboot, and verify that an invalid root falls back without disk changes.

## Current limits

- the driver is the legacy transitional virtio-blk transport used by QEMU;
- I/O is synchronous and polling;
- GenericFS uses a fixed 64-inode table and contiguous extents;
- GenericFS journaling, fsck, timestamps, symlinks and hard links are future work;
- no page cache/writeback layer yet;
- AHCI/NVMe and VirtIO-SCSI remain future device backends.

The VFS and BlockDevice boundaries are already independent of these limits.
