# lubb-memory

The memory subsystem of the Lubb kernel, as a standalone crate. It is built
and tested on the host: no kernel, no bootloader, no QEMU. Wiring it into the
kernel is a later step, done where the kernel tree lives.

## What is here

| Module | What it does |
| --- | --- |
| `frame` | Physical frame allocator. One free list; the next-frame links are stored inside the free frames themselves, so nothing is allocated to track free memory. |
| `arch` | The architecture boundary. Entry bit layout, table indices, flag bits, canonical address ranges, and the `Tlb` hook every table change goes through. x86_64 only, and only here. |
| `paging` | Four-level page tables: `map`, `unmap`, `translate`, `set_flags`, and `teardown` which returns every frame an address space held. All `unsafe` lives in one inner module. |
| `region` | Address-space regions as a fixed-size sorted array. Look up the region holding an address; refuse overlapping mappings. |
| `guard` | A stack layout with one unmapped page below it, and `map_stack` which maps the stack and leaves the guard alone. |
| `heap` | The kernel heap: a bump allocator behind a `Heap` trait, so a size-class slab allocator can replace it without touching callers. |
| `layout` | The fixed address-space layout: user program at the bottom, canonical hole, direct physical map, kernel in the top 2 GiB. |

## Running the tests

```sh
cargo test
```

63 tests. No toolchain components beyond stable Rust, no dependencies.

## How the host tests work

The allocator and the page tables reach memory through the direct map,
`virt = phys + offset`. On the host that offset points at a page-aligned arena
of ordinary heap memory, so the tests exercise the real code over real page
tables: `tests/paging.rs` reads the entries back byte for byte instead of
trusting the crate's own walker.

## What it refuses

Every mechanism here answers one question: what breaks without it?

- No copy-on-write and no fork. Spawning shares read-only text and gives the
  child its own data and stack. COW would exist only to make fork cheap, and
  Lubb does not fork.
- No demand paging, no swap, no page cache. All three defer work to a fault
  handler that would then need its own memory to run.
- No 2 MiB pages yet: 4 KiB only, because nothing here is big enough for the
  difference to pay for the extra path.
- No locks. One core is assumed until the scheduler exists.

## Flushing and teardown

Every mutation of a table goes through the `Tlb` hook, because writing an entry
does not change a translation the CPU already cached: an unmapped page that
still translates is a silent use-after-free, and a new mapping that does not
translate is a fault in code that looks correct. On x86_64 the real
implementation is `invlpg` for one page and a CR3 reload for all of them; that
instruction needs privileged state, so the kernel supplies it. `NoFlush` is the
stand-in the host tests use, and the tests use a recorder to prove the hook is
actually called.

`PageTable::teardown` frees every frame the space maps and every table it is
made of, including the root, and returns the count. A frame shared with another
address space is freed by teardown, so a shared frame must be unmapped from the
space that is going away first; the test for that case checks the free count
comes back exactly to where it started.

## What the kernel must still do when this is wired in

- Provide the real `Tlb`: `invlpg` after a single change, CR3 reload for
  `flush_all`, and a CR3 load when switching address spaces.
- Install `BumpHeap` as the global allocator once the heap pages are mapped.
- Decide how much of the bootloader's page tables to keep. The recommendation
  on the table: keep Limine's tables, then switch once to Lubb's own by copying
  the entries we depend on, rather than rebuilding paging cold at boot.
