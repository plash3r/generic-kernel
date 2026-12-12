#!/usr/bin/env bash
# Run from the repository root after building the smoke image.
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
printf 'ext2-host-marker' > "$work/marker"
python3 -c 'import sys; open(sys.argv[1],"wb").write(b"L"*300000)' "$work/host"
for size in 1024 2048 4096; do
    volume="$work/ext4-$size.img"
    truncate -s 32M "$volume"
    mke2fs -q -F -b "$size" -t ext4 -O none,extent,filetype,sparse_super,large_file,has_journal "$volume"
    # Reuse the ext2 VFS probe. Only the committed log contains its valid seed.
    printf 'uncommitted-data' > "$work/old"
    debugfs -w -R "write $work/old /EXT2-FIXTURE" "$volume"
    debugfs -w -R "write $work/host \"/Linux indirect data.bin\"" "$volume"
    block=$(debugfs -R 'bmap /EXT2-FIXTURE 0' "$volume")
    truncate -s "$size" "$work/marker" "$work/old"
    printf 'journal_open\njournal_write -b %s %s/old\njournal_write -b %s %s/marker\njournal_close\n' "$block" "$work" "$block" "$work" | debugfs -w "$volume"
    dumpe2fs -h "$volume" | grep 'needs_recovery'
    python3 scripts/run.py --smoke --storage-image "$volume" --expect-storage ext4-write
    sha256sum "$volume" > "$work/hash"
    python3 scripts/run.py --smoke --storage-image "$volume" --expect-storage ext4-recover
    sha256sum -c "$work/hash"
    debugfs -R "dump \"/Generic files/Sparse indirect.bin\" $work/guest" "$volume"
    python3 -c 'import sys; assert open(sys.argv[1],"rb").read()==bytes(300*1024+3)+b"generic-ext2-persisted"' "$work/guest"
    e2fsck -fn "$volume"
done
