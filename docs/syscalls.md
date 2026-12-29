# The syscall and IPC interface: a recommendation

Written 29 Dec 2026. Research first, then one design, then the alternative it
replaces. Nothing here is implemented: this is the decision Youssef delegated,
put in front of him before it becomes code.

## What is in the tree today

Read, not assumed.

- `kernel/src/syscall.rs`: one `SYSCALL`/`SYSRET` entry, arguments in the Linux
  register order, the number in `rax`, a negative errno back in `rax`. Twenty-one
  numbers are allocated across six groups (`EXIT`, `YIELD`, `THREAD_CREATE`,
  `PROCESS_SPAWN`, `WAIT`, `HANDLE_CLOSE`, `MEM_ALLOC`/`MAP`/`UNMAP`,
  `ENDPOINT_CREATE`/`IPC_CALL`/`IPC_RECV`/`IPC_REPLY`, `TIME_MONOTONIC`,
  `DISPLAY_*`, `INPUT_*`, `DEBUG_WRITE`). Two are implemented. The other nineteen
  return `ENOSYS`.
- `crates/abi/src/ipc.rs`: an `Endpoints` trait with `create`, `grant`, `call`,
  `recv`, `reply`, `close`, a `Handle` as the authority, and a one-word message.
  It is already capability-shaped.
- `kernel/src/ipc.rs`: an implementation of that trait with four endpoints, four
  outstanding calls and four handles a thread, keyed by a per-thread `held` row.
- `crates/abi/src/service/`: `ClockService`, `DisplayService`, `InputService`,
  `PowerService`, `StorageService` - five traits that are already the shape of a
  capability interface: a small set of methods on one object, no numbers.

So the kernel has a numbered table with two entries, and an unnumbered
capability IPC that is written but not reachable from ring 3. The choice is which
of those the interface becomes.

## What the four systems do, and what each buys and pays

**Linux.** A numbered table, appended to forever. The x86_64 table carries 422
entries and its highest number is 472: the gaps are calls that were removed and
can never be reused. The boundary is the userspace ABI, and it is the stable one:
"that interface is very stable over time, and will not break"
(`Documentation/process/stable-api-nonsense.rst`). Everything *inside* the
kernel is explicitly not stable; that document exists to say so.
Buys: a binary built before 0.9 still runs. Pays: a permanent namespace, no
reuse of a number ever, and every argument struct is a compatibility surface for
life. The price is paid because Linux does not compile its users' programs.

**seL4.** No table. A caller invokes a *capability*: the message tag carries a
label, a length and a capability count, the arguments go in message registers,
and the object's type decides what the label means (`manual/parts/ipc.tex`).
Buys: authority and naming are the same object. There is no ambient authority
and no global namespace to allocate; a thread that was not granted the capability
cannot name the operation at all. Pays: every call needs a capability in hand, so
the interesting design work moves into how capabilities are made and passed, and
the interface is per-object-type rather than one flat list.

**Fuchsia.** Channels carry bytes and handles, in order; `zx_channel_write`
enqueues, `zx_channel_read` dequeues, `zx_channel_call` does both and matches the
reply by a transaction id the kernel supplies, and handles are moved atomically
into the channel (`fuchsia.dev`, channel). Buys: one primitive for every protocol,
and handles as ordinary data. Pays: the message contents are the ABI, so nothing
in the kernel type-checks them; the type safety lives in generated bindings
above.

**Redox.** A Rust crate, `redox_syscall`, is the contract: `call`, `data`, `io`,
`scheme`, `number`, `error`, `flag` modules, unix-compatible numbering, and
schemes for file-like resources (`redox-os/design`, `syscalls.toml`). Buys: one
crate is the whole interface and Rust types are its vocabulary. Pays: it keeps
Unix numbering anyway, and so inherits the table's permanence without needing the
binary compatibility that justifies it.

## The part that decides it

Lubb will never run a binary it did not compile. There is no third-party binary
to keep working, no distribution, no out-of-tree driver. Every program is built
against the same tree, which means the reason Linux has a numbered table - a
stable ABI for programs it does not compile - does not apply here at all.

What a monomorphic, compile-time-checked interface buys: the signature is checked
at the call site by rustc. A wrong argument count or type is a compile error
rather than an `EINVAL` at three in the morning. No table, no dispatch on a
number, no permanent gaps, and no `ENOSYS` stubs for calls that were allocated
before they were designed. What it costs: there is no ABI for anything built
outside the tree, ever - which is the point, but it must be said - and a call
that is a direct call rather than a number is harder to see in a register dump,
so the tracing story has to come from the interface rather than from `strace`
on a table.

## The recommendation

**One primitive, N object types.** Keep the single `SYSCALL` entry. Replace the
numbered table with a capability invocation: the call names a handle, carries a
small invocation label, and up to three words; the object the handle names
decides what the label means. The payload is a fixed word set now, and becomes a
byte-and-handle message the day there is an address space to copy one out of.

The families collapse into objects: `Thread`, `Memory`, `Endpoint`, `Clock`,
`Display`, `Input`, `Debug`. `EXIT` and `YIELD` stay as the two bootstrap calls
that need no capability, because a thread that has just been created has nothing
yet. Everything else is a method on a capability, and the five `abi::service`
traits become the *definitions* of those methods rather than a parallel
vocabulary: `ClockService::millis` is what `Clock::invoke(MILLIS)` means.

That is seL4's shape, narrowed to what one machine and one tree need, with
Fuchsia's message discipline for the payload.

**The alternative, rejected: grow the numbered table.** It is what the tree has,
it is what every disassembler and every tutorial expects, and it would work. It
is rejected because it buys binary compatibility Lubb will never need, and pays
for it with a namespace that is permanent from the first commit: nineteen of the
twenty-one numbers are already allocated for calls that do not exist, and every
one of them is now a promise.

**Also rejected: an asynchronous message queue.** The existing design is
synchronous call, receive, reply, which is what the desktop's services actually
do - a frame asks the clock for the time and waits. A queue is a second thing to
reason about, and it can be added behind an endpoint later without changing the
primitive.

## Migration cost, from what is there

Small, because the capability half is already written.

- `kernel/src/ipc.rs` and `crates/abi/src/ipc.rs` need no redesign: they are the
  `Endpoint` object. What they need is to be reachable from ring 3 and a handle
  table that is per process rather than a `[[bool; 4]; MAX_THREADS]` row.
- `syscall.rs` loses the table and the six-group numbering, keeps the entry stub
  and its register convention, and gains a handle lookup and a per-object-type
  dispatch. `EXIT` and `YIELD` keep numbers.
- The nineteen `ENOSYS` stubs are deleted rather than filled, which is the whole
  saving: there is no compatibility debt to pay because none was created.
- The desktop does not change. It talks to `abi::service` traits through `Mock`
  today and would talk to the same traits through capabilities tomorrow.
- The one thing that must be designed rather than moved is how a capability is
  *granted* across a process boundary: `Endpoints::grant` takes a slot number
  today, which is a placeholder for a real transfer.

Order I would do it in: wire `IPC_CALL`/`RECV`/`REPLY` to the existing `Ipc`
first, with `DEBUG_WRITE` still numbered, so the primitive is proven from ring 3
before the table is removed. Then move `Clock` and `Display` onto capabilities,
which are the two the desktop needs. Then delete the rest of the table.

## Status, 29 Dec

Two of the three steps are in the tree, each committed and each booted.

- `IPC_CALL`, `IPC_RECV` and `IPC_REPLY` reach the existing `Ipc` from ring 3
  with `DEBUG_WRITE` still numbered, and a ring 3 thread made a real call and
  took a real reply on a boot (`user: ipc call` in the serial log).
- The handle table is one `HandleTable` per process rather than a four-wide row
  per thread. Host tests in `crates/abi/tests/handles.rs`; the boot path puts a
  thread in a second process and prints both refusals - a handle from another
  process does not resolve, and a grant across the boundary is refused with
  `CrossProcess`.

What remains is the third step: `Clock` and `Display` onto the primitive, then
the nineteen `ENOSYS` stubs and the numbered table deleted.

## What I am not proposing

Not a stable ABI, not a POSIX shape, not a table with room reserved for the
future. The interface is allowed to change with the tree, and the one thing that
must be permanent is the discipline that a capability is the only way to name an
operation.

## Sources

- `Documentation/process/stable-api-nonsense.rst`, docs.kernel.org/6.6.
- `arch/x86/entry/syscalls/syscall_64.tbl`, counted 29 Dec 2026: 422 entries,
  highest number 472.
- `manual/parts/ipc.tex`, github.com/seL4/seL4.
- `fuchsia.dev/fuchsia-src/reference/kernel_objects/channel`.
- `redox-os/design`, `design/syscalls.toml`.

## The interface, now that the table is gone

Six numbers, and the rest of the interface is a handle.

    EXIT          0    the thread stops; nothing to invoke with
    YIELD         1    the thread gives up its turn; same reason
    IPC_CALL     21    call the endpoint a handle names
    IPC_RECV     22    wait for a call on an endpoint this thread serves
    IPC_REPLY    23    answer the token a receive returned
    DEBUG_WRITE  60    say something with no handles at all

The nineteen numbers that returned ENOSYS are deleted, not implemented. That
was the whole saving of the capability design: there is no compatibility debt
to pay because none was ever created, and a program that called
`DISPLAY_PRESENT` at 43 was calling a promise rather than an operation.

What a program does instead: it is granted a handle, and it invokes. The clock
proves it - `millis` and the wall clock come from a thread behind an endpoint -
and the display proves it the harder way: the framebuffer is a memory object the
compositor is granted, a present is one word saying a frame is up, and a thread
in another process that tries every handle number the table could hold maps
nothing at all.

The three IPC numbers are still numbers because the primitive's own entry is the
one thing a handle cannot name. They are the last of the table, and they go when
the entry takes a handle and an invocation label instead - which is the next
piece of this work, not this one.
