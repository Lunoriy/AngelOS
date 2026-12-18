# AngelFS page cache

AngelFS keeps regular-file pages in memory in a fixed-size LRU cache of 64
pages (256 KiB). A page is keyed by inode and logical page index. Reads fill
the cache on a miss and reuse the cached page on a hit.

Writes go to the cache and mark the page dirty. A dirty page is written to a
fresh copy-on-write block before its metadata is committed. Dirty pages are
written back when they are evicted, by the kernel flusher thread every 250 ms,
and by `Volume::sync()`. `sync()` also publishes pending metadata. Unmount,
shutdown and reboot call `sync()`, so a file written and flushed before power
off is readable after a fresh boot and mount.

The cache is exact for truncate and unlink: both drop every cached page of the
affected inode. Growing a file zero-fills the new bytes, and two partial writes
to one page merge in the cached page, so a page is never torn.

## Interfaces

- `cache` shell command: pages used, capacity, dirty pages, hits, misses,
  evictions and write-backs.
- `fsync(74)` (`SYS_FSYNC` native and Linux ABI, `user_fsync()` in
  `user/runtime.h`): flush dirty pages and metadata for the mounted volume.
  The Linux ABI accepts an open file descriptor and returns `EBADF` for a
  closed descriptor.

Host tests are in `libs/angelfs/tests/cache.rs`. `scripts/test-angelfs.sh`
runs the guest probes: one reads a file twice after a remount to show the
second read is a cache hit, and one writes a file, calls `fsync`, re-reads it,
then checks it again after a fresh boot.
