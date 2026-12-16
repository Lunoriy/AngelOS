# File-backed mmap

Linux mode maps a real file descriptor with `mmap(2)`. Anonymous private
mappings stay on the existing zero-filled bump path in `kernel/src/process.rs`.

## Behaviour

- `MAP_PRIVATE`: pages are read lazily from the file when first touched. A
  first write copies the page, so the file never changes.
- `MAP_SHARED`: pages are read lazily and writes are flushed back to the file
  when the range is unmapped. Writable mappings need a writable descriptor;
  readable mappings need a readable descriptor.
- The mapping keeps its own path, size and file offset. Closing the descriptor
  after `mmap` does not invalidate the mapping.
- Pages are served one 4 KiB page at a time through the VFS `read_at` path. On
  a mounted volume that is AngelFS block-wise reading from the inode, not a
  whole-file copy.
- `munmap` drops page-table entries and frames, flushes shared pages, and
  returns the address range to the mapping allocator. File mappings also accept
  partial ranges; anonymous mappings keep the complete-mapping rule.
- `mprotect` updates permissions on anonymous and file mappings. Asking for
  `PROT_WRITE` on a shared mapping whose descriptor was read-only returns
  `-EACCES` without changing the mapping. W+X requests return `-EINVAL`.
- `msync(2)` is a no-op and returns success. Writeback happens on `munmap`.
- Page faults for a lazy file page or a private COW page are resolved in the
  ring-3 page-fault handler and the instruction is retried. Any other fault
  keeps the existing process kill path.

## Limits

- Up to 32 mappings per process and 64 MiB per mapping.
- `open` still refuses `O_RDWR`; shared writable mappings use an `O_WRONLY`
  descriptor with `PROT_WRITE`.
- There is no page cache shared between mappings, no growth or truncation
  invalidation, and no writeback on process exit without `munmap`.
