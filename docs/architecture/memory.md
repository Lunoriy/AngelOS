# Memory

Read from commit `e091c09`. Line numbers refer to that tree.

Three layers sit on top of each other: a buddy frame allocator for physical
pages, a slab heap behind `GlobalAlloc` for kernel objects, and a paging layer
that owns the tables and the permissions. `kernel/src/main.rs` starts them in
this order:

| Order | Call | Line |
| --- | --- | --- |
| 1 | `memmap::adopt_from_bootinfo` | `kernel/src/main.rs:277` |
| 2 | `memmap::init_frames` | `kernel/src/main.rs:303` |
| 3 | `paging::init` | `kernel/src/main.rs:317` |
| 4 | `heap::init` | `kernel/src/main.rs:354` |

The DMA pool needs no init: it is a static array in BSS
(`kernel/src/dma.rs:22`).

## 1. Physical memory

### 1.1 The firmware map

The kernel does not parse E820. It reads the UEFI memory descriptors the loader
handed over and copies them into a fixed table.

| Item | Value | Line |
| --- | --- | --- |
| Page size | 4096 | `kernel/src/memmap.rs:12` |
| Region slots | 192 | `kernel/src/memmap.rs:13` |
| Largest accepted map | 1 MiB | `kernel/src/memmap.rs:149` |
| Region record | `{ start: u64, pages: u64, ty: u32 }` | `kernel/src/memmap.rs:25` |

`classify` walks the descriptor buffer with the descriptor stride the firmware
reported, so 40-byte and 48-byte descriptors both work
(`kernel/src/memmap.rs:159`). It keeps the first 192 descriptors with a
non-zero page count and sums bytes into five buckets: total, usable, loader,
ACPI (`reclaim` + `NVS`), reserved and MMIO. MMIO and MMIO-port descriptors are
kept out of the RAM totals on purpose (`kernel/src/memmap.rs:186`).

`capture` is the UEFI-side path used by the `efi_main` diagnostic entry
(`kernel/src/memmap.rs:137`). The real boot path is
`adopt_from_bootinfo`, which re-classifies the map after `ExitBootServices`
from the `BootInfo` copy. It rejects a null address, a zero length, more than
1 MiB of descriptors and a zero descriptor size
(`kernel/src/memmap.rs:149`).

### 1.2 Frame space

`init_frames` builds a bitmap with one bit per 4 KiB frame
(`kernel/src/memmap.rs:261`). The frame count is the highest end address of a
RAM-backed region divided by 4096, and only types 1..=10 and 13 extend the
count (`kernel/src/memmap.rs:274`). MMIO windows and PCIe holes sit at high
addresses and must not inflate it.

The bitmap lives in RAM. The kernel picks the largest conventional region that
can hold it plus 1 MiB of slack (`kernel/src/memmap.rs:288`) and starts by
marking every frame used, then clearing every conventional one
(`kernel/src/memmap.rs:326`). The bitmap's own pages and the AP trampoline page
at physical `0x8000` are set used again (`kernel/src/memmap.rs:331`,
`kernel/src/memmap.rs:341`). This happens before the buddy free maps are
allocated, so a free map cannot take the trampoline frame.

### 1.3 Buddy allocator

| Item | Value | Line |
| --- | --- | --- |
| Orders | 11 (0..10) | `kernel/src/memmap.rs:74` |
| Largest block | 1024 frames = 4 MiB | `kernel/src/memmap.rs:74` |
| Free list head per order | `HEADS: [u32; 11]` | `kernel/src/memmap.rs:78` |
| Free bitmap per order | `FREE_MAP` | `kernel/src/memmap.rs:79` |

Free blocks carry their own list links in the first 8 bytes of the block: a
free block is by definition unused (`kernel/src/memmap.rs:500`). `buddy_free`
merges with the buddy while the buddy is free at that order
(`kernel/src/memmap.rs:554`); `buddy_alloc` splits a larger block down to the
requested order (`kernel/src/memmap.rs:575`).

`seed_buddy` allocates the eleven free maps from the bitmap allocator, then
releases every free frame through `buddy_free` so each block lands at the
largest order it can form (`kernel/src/memmap.rs:596`). The bitmap stays valid
and is read for diagnostics only.

The public API rounds up: `alloc_frames(count)` asks for the order of the next
power of two, so `free_frames` must be called with the same `count`
(`kernel/src/memmap.rs:626`, `kernel/src/memmap.rs:645`). A double free is
filtered by the per-order free bit before the merge (`kernel/src/memmap.rs:662`).

Locking has two parts. `FrameIrq` saves `RFLAGS`, masks interrupts and restores
the observed IF on drop (`kernel/src/memmap.rs:89`); a spinlock serialises the
buddy metadata. The order is fixed: heap lock first, frame lock second
(`kernel/src/sync.rs:3`).

Other entry points:

| Function | Purpose | Line |
| --- | --- | --- |
| `reserve_frame` | split a block to own one frame, used for `0x8000` | `kernel/src/memmap.rs:684` |
| `alloc_zeroed_frame` | one frame, zeroed, used for page tables | `kernel/src/memmap.rs:724` |
| `largest_free_block` | largest order with a non-empty list | `kernel/src/memmap.rs:730` |
| `is_frame_used` | bitmap probe, false when the buddy is not ready | `kernel/src/memmap.rs:668` |

## 2. Paging

### 2.1 Kernel tables

`paging::init` computes the mapped range from the frame count, rounds it up to
2 MiB and covers it with 1 GiB tables (`kernel/src/paging.rs:100`). Every 2 MiB
leaf is present, writable and executable at first; the image pass below takes
the execute bit away from everything that is not code.

The identity map may not leave PML4[0], because PML4[1] is the user window. A
machine whose RAM would need more than 512 GiB of 1 GiB tables is refused at
boot instead of overwriting that slot (`kernel/src/paging.rs:111`).

The map is an identity map in the low half: PML4[0] points at one PDPT, whose
entries point at page directories (`kernel/src/paging.rs:127`). For a 512 MiB
machine that is one PDPT, one page directory, 256 huge leaves.

Flag bits are local constants: `PRESENT`, `WRITE`, `USER`, `PWT`, `PCD`,
`HUGE` and bit 63 `NX` (`kernel/src/paging.rs:28`).

`paging::init` loads the new `CR3` as its last step
(`kernel/src/paging.rs:168`). Nothing uses the firmware's page tables after
that.

### 2.2 W^X on the kernel image

`kimage::discover` reads the linker symbols from `kernel/kernel.ld` instead of
parsing a header (`kernel/src/kimage.rs:49`, `kernel/kernel.ld:6`). The four
sections are text, rodata, data and BSS:

| Section | Protection | Line |
| --- | --- | --- |
| `.text` | read-only, executable | `kernel/src/kimage.rs:62` |
| `.rodata` | read-only, NX | `kernel/src/kimage.rs:63` |
| `.data` | writable, NX | `kernel/src/kimage.rs:64` |
| `.bss` | writable, NX | `kernel/src/kimage.rs:65` |

`protect_image` splits each 2 MiB leaf that overlaps the image into 512 4 KiB
pages, then sets each page from `Image::protection`
(`kernel/src/paging.rs:181`). Every 2 MiB leaf outside the image gets `NX` and
keeps `WRITE` (`kernel/src/paging.rs:215`). A split that cannot get a frame is
counted and leaves that 2 MiB region executable; `WX_ACTIVE` is then false and
`vm test` reports it (`kernel/src/paging.rs:164`).

The hardening bits are set in this order, and NX before the first NX leaf is
used:

| Bit | Effect | Line |
| --- | --- | --- |
| `EFER.NXE` | NX bits are legal | `kernel/src/paging.rs:253` |
| `CR0.WP` | ring 0 obeys read-only pages | `kernel/src/paging.rs:275` |
| `CR4.SMEP` | no ring-0 fetch from user pages | `kernel/src/paging.rs:303` |
| `CR4.SMAP` | no ring-0 data access to user pages unless AC=1 | `kernel/src/paging.rs:303` |

SMEP and SMAP are only set when CPUID advertises them
(`kernel/src/paging.rs:307`). `user_access_begin`/`user_access_end` bracket the
`stac`/`clac` window for kernel copies to user memory
(`kernel/src/paging.rs:335`, `kernel/src/paging.rs:341`).

### 2.3 Kernel mapping operations

| Function | What it maps | Line |
| --- | --- | --- |
| `map_page` | 4 KiB, writable or read-only, always NX | `kernel/src/paging.rs:474` |
| `map_mmio` | identity, writable, NX, `PWT|PCD` | `kernel/src/paging.rs:490` |
| `set_page_permissions` | change one leaf, split 2 MiB first | `kernel/src/paging.rs:510` |
| `unmap_page` | clear the leaf, `invlpg` | `kernel/src/paging.rs:579` |
| `flush_local_tlb` | reload `CR3` | `kernel/src/paging.rs:860` |

`map_mmio` is how the framebuffer, the LAPIC, the IOAPIC and the HPET registers
become reachable (`kernel/src/splash.rs:227`). `set_page_permissions` is used
for the AP trampoline: writable while it is copied, then read-only and
executable (`kernel/src/smp.rs:238`, `kernel/src/smp.rs:257`).

`split_2m` reloads `CR3` because a stale 2 MiB TLB entry would otherwise
survive the split (`kernel/src/paging.rs:540`).

### 2.4 User address spaces

The user window is fixed and lives in PML4 slot 1, outside the identity map:

| Constant | Value | Line |
| --- | --- | --- |
| `USER_BASE` | `0x0000_0080_0000_0000` (512 GiB) | `kernel/src/paging.rs:54` |
| `USER_LIMIT` | `USER_BASE + 1 GiB` | `kernel/src/paging.rs:55` |
| `USER_STACK_TOP` | `USER_BASE + 256 MiB` | `kernel/src/paging.rs:56` |
| `IDENTITY_LIMIT` | 512 GiB, the first byte the identity map can occupy | `kernel/src/paging.rs:58` |

The window used to start at 1 GiB, inside PML4[0], where it overlapped the
identity map as soon as the machine had 1 GiB of RAM or more. Moving it to
PML4[1] makes the size of RAM irrelevant; the comment above the constants says
so (`kernel/src/paging.rs:46`).

`create_user_root` allocates a PML4 and a PDPT, copies every kernel PDPT entry
so the identity map and the MMIO entries stay reachable, and sets the `USER` bit
on the PML4 entry (`kernel/src/paging.rs:600`). PML4[1] is left empty: `walk_in`
allocates its PDPT, page directory and page table on demand and sets `USER` on
each level it creates (`kernel/src/paging.rs:622`, `kernel/src/paging.rs:667`).

`map_user_page` rejects a writable and executable page and any address outside
the window (`kernel/src/paging.rs:709`). `unmap_user_page` only clears leaves
that carry `USER` (`kernel/src/paging.rs:735`). `destroy_user_root` frees the
copied PDPT under PML4[0] and every table under PML4[1] and above; nothing the
process shares with the kernel is freed (`kernel/src/paging.rs:805`).

`user_range_ok` is the syscall pointer check. It walks every page of the range
in the target address space and checks `USER`, and `WRITE` or `NX` when asked,
without dereferencing the pointer (`kernel/src/paging.rs:759`).

A context switch writes `CR3` only when the target root differs from the current
one; kernel threads share the kernel root (`kernel/src/paging.rs:628`).

### 2.5 Stacks

Every CPU index up to `MAX_CPUS = 64` owns its kernel stack and five IST
stacks as BSS arrays (`kernel/src/acpi.rs:27`, `kernel/src/arch.rs:53`):

| Stack | Bytes | Line |
| --- | --- | --- |
| Kernel `RSP0` | 32768 | `kernel/src/arch.rs:43` |
| Double fault (IST1) | 16384 | `kernel/src/arch.rs:44` |
| Page fault (IST4) | 16384 | `kernel/src/arch.rs:48` |
| Exception (IST5) | 16384 | `kernel/src/arch.rs:45` |
| NMI (IST2) | 4096 | `kernel/src/arch.rs:46` |
| Machine check (IST3) | 4096 | `kernel/src/arch.rs:47` |

That is 2 MiB of kernel stacks and 3.5 MiB of IST stacks in BSS at 64 CPU
slots, whether or not the CPUs exist.

## 3. Heap

`AngelAlloc` implements `GlobalAlloc`, so `Box`, `Vec` and everything built on
them work in the kernel (`kernel/src/heap.rs:993`). Two paths share one lock
(`kernel/src/heap.rs:123`); every entry point masks interrupts with `IrqGuard`
and restores the exact IF state on drop (`kernel/src/heap.rs:153`).

### 3.1 Slab path

Serves `size <= 1024` with `align <= 16` (`kernel/src/heap.rs:43`,
`kernel/src/heap.rs:46`). One 4 KiB page holds one slab: a 64-byte header and
equal slots, each with an 8-byte slot header before the user pointer
(`kernel/src/heap.rs:33`, `kernel/src/heap.rs:38`).

| Class | Slot stride | Slots per page |
| --- | --- | --- |
| 8 | 16 | 252 |
| 16 | 24 | 168 |
| 32 | 40 | 100 |
| 64 | 72 | 56 |
| 128 | 136 | 29 |
| 256 | 264 | 15 |
| 512 | 520 | 7 |
| 1024 | 1032 | 3 |

The three numbers in each row come from the constants at
`kernel/src/heap.rs:33` to `kernel/src/heap.rs:38`: `(4096 - 64) / (size + 8)`.

Free slots form an intrusive list inside the page, so seeding the allocator
needs no memory of its own (`kernel/src/heap.rs:348`). Allocation pops the head
and moves a slab with spare capacity to the front, which keeps the common case
O(1) (`kernel/src/heap.rs:305`).

Every slot carries a magic, the requested size and a redzone of `0xA5` bytes up
to the class size (`kernel/src/heap.rs:101`). `free_slab` validates the slab
magic, the slot geometry, the slot header and the redzone before it links the
slot back (`kernel/src/heap.rs:422`). A double free is caught by walking the
free list of that one slab first, because the first free overwrites the slot
header (`kernel/src/heap.rs:451`).

### 3.2 Large path

Anything larger than 1024 bytes, or with alignment above 16, goes straight to
the buddy allocator (`kernel/src/heap.rs:493`). The block is
`size + align + 64 + 16` bytes rounded up to frames and then to the next order;
`MAX_BLOCK` caps it at 1024 frames, 4 MiB (`kernel/src/heap.rs:49`).

The caller gets an aligned pointer inside the block. A 32-byte `LargeHeader`
with magic, checksum, base, order and size sits 64 bytes before it
(`kernel/src/heap.rs:89`), and 16 guard bytes follow the requested size. Free
validates the header and the checksum before returning the block
(`kernel/src/heap.rs:533`). The checksum is a rotated-xor hash scaled by
`0x9E37_79B1` (`kernel/src/heap.rs:191`); it catches a damaged header, not an
attacker.

### 3.3 Accounting and maintenance

`stats` reports live bytes, peak bytes, allocation and free counts, double
frees, invalid frees, large live blocks, trims and redzone hits
(`kernel/src/heap.rs:604`). `trim` returns every slab page with no live object
to the buddy and clears its magic first (`kernel/src/heap.rs:572`). `audit`
walks all eight classes and checks slab magic, class, slot arithmetic, free-list
length, per-class counters and the total byte sum (`kernel/src/heap.rs:638`).

`realloc` keeps the block when the new size fits the class, otherwise it copies
and frees (`kernel/src/heap.rs:1025`).

## 4. DMA pool

A fixed pool of 8 page-aligned pages in BSS (`kernel/src/dma.rs:17`,
`kernel/src/dma.rs:22`). A `Buffer` is an exclusive lease on one page and
returns it on drop (`kernel/src/dma.rs:35`). The kernel identity-maps RAM, so
`Buffer::address` is both the CPU pointer and the physical address a device
sees (`kernel/src/dma.rs:61`).

The pool is allocation-free and deliberately small. It has no IOMMU
translation, no bounce buffers and no asynchronous ownership transfer: a driver
must wait for completion before the lease is dropped (`kernel/src/dma.rs:9`).

## 5. Self-tests

| Command | Function | Checks | Line |
| --- | --- | --- | --- |
| `mem test [frames]` | `memmap::frame_self_test` | writes and verifies a pattern in each frame, then frees | `kernel/src/memmap.rs:416` |
| `mem stress [cycles]` | `memmap::buddy_self_test` | single-frame round trips plus 1000 eight-frame allocate/free rounds | `kernel/src/memmap.rs:741` |
| `vm test` | `paging::self_test` then `paging::wx_self_test` | map, translate, write, read, unmap at `0xFFFF_9000_0000_0000`; then nine permission checks read from the page tables | `kernel/src/paging.rs:898`, `kernel/src/paging.rs:1092` |
| `heap test` | `heap::self_test` | `Box`, `Vec`, every class, 400 live blocks, alignment, large path, redzones, double free, foreign pointer, trim, audit | `kernel/src/heap.rs:731` |
| `block test` | `block::self_test`, which calls `dma::self_test` | all 8 DMA leases, exhaustion, alignment, distinctness, return on drop | `kernel/src/block.rs:430` |

`wx_self_test` asks the page tables, not a cached flag: kernel text must be
read-only and executable, `READ_ONLY_SENTINEL` read-only and NX,
`WRITABLE_SENTINEL` writable and NX, and a fresh frame writable and NX
(`kernel/src/paging.rs:1105`). Faults stay fatal by policy, so no test provokes
a page fault.

Boot also runs `paging::high_memory_test` (`kernel/src/paging.rs:986`) from
`kernel/src/main.rs:620`. It reserves a frame above 1 GiB and writes it, builds
a process root with RAM that high present, maps a user page at `USER_BASE` in
that root, and checks that CPU 0 and CPU 1 each own different IST stacks. On a
machine with 1 GiB or less the high-RAM step prints that it was skipped instead
of failing (`kernel/src/paging.rs:1012`).

## 6. Invariants

1. The frame bitmap covers addresses up to the highest RAM-backed region and
   nothing above it. MMIO never enters the frame count
   (`kernel/src/memmap.rs:274`).
2. Every buddy block is fully inside the bitmap, and a block on a free list is
   marked free at its order (`kernel/src/memmap.rs:554`).
3. `free_frames` takes the same `count` that `alloc_frames` took; otherwise the
   order does not match the block (`kernel/src/memmap.rs:645`).
4. The kernel lock order is heap, then frame (`kernel/src/sync.rs:3`).
5. No leaf inside the kernel image is writable and executable
   (`kernel/src/paging.rs:181`).
6. Every user page is inside `[USER_BASE, USER_LIMIT)` and is never W+X
   (`kernel/src/paging.rs:709`).
7. The identity map stays inside PML4[0]; the user window owns PML4[1] and
   shares no page table with the kernel (`kernel/src/paging.rs:111`,
   `kernel/src/paging.rs:805`).
8. Every pointer that crosses the syscall boundary is checked page by page in
   the target root before it is used (`kernel/src/paging.rs:759`).
9. A heap free either validates a slot or a large header; a pointer that
   matches neither is rejected and counted (`kernel/src/heap.rs:285`).

## Limits

- No reclaim and no swap. Frames and slab pages only move between the free
  lists on explicit free or `trim` (`kernel/src/heap.rs:572`).
- No copy-on-write and no demand paging. A user page exists only after the ELF
  loader mapped it, and a user fault kills that process, not the kernel
  (`kernel/src/user.rs:400`).
- The identity map cannot leave PML4[0], so a machine with more than 512 GiB of
  RAM does not boot (`kernel/src/paging.rs:111`).
- `config` has no per-process memory count; a process cannot be charged for the
  frames it holds.
- Large allocations are one buddy block, so 4 MiB is a hard ceiling
  (`kernel/src/heap.rs:49`). A request above it returns null.
- Slab pages are never split or merged, and there is no per-CPU cache: one lock
  covers all kernel allocations (`kernel/src/heap.rs:123`).
- `stats()` reports `frame_free` from the buddy counter but computes
  `frame_used` from the boot counter `FRAME_FREE`, so after seeding the two do
  not add up to `frame_total` (`kernel/src/memmap.rs:442`).
- The heap header says "at most 504 objects per class"
  (`kernel/src/heap.rs:20`). With the 8-byte slot header the real maximum is 252,
  in the 8-byte class.
- `kimage.rs` says the loader copies the image to `0x0100_0000`
  (`kernel/src/kimage.rs:5`); `kernel/kernel.ld` links it at `0x04000000`
  (`kernel/kernel.ld:6`). The linker script is what runs.
- Stacks are static BSS for all 64 CPU slots, even on a single-CPU machine
  (`kernel/src/arch.rs:53`).
- The DMA pool is 8 pages with no queue and no IOMMU (`kernel/src/dma.rs:17`).

## See also

- [Boot](boot.md): how the memory map reaches the kernel.
- [Scheduler](scheduler.md): kernel stacks and context switches.
- [SMP](smp.md): the trampoline page and per-CPU data.
- [Interrupts](interrupts.md): IST stacks and fault reporting.
- [Storage](storage.md): who uses the DMA pool.
- [Process](process.md): address spaces per process.
- [Syscalls](syscalls.md): the pointer validation rule.
- [Security](security.md): W^X, NX, SMEP and SMAP as a set.
- [Documentation index](../README.md)
