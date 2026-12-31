# The numbered calls, and what authorizes each one

Written 31 December 2026, on branch `capability/rights`. Every call in
`kernel/src/syscall.rs`'s table, what it names, and what decides whether the
caller may do it. "Test" names the line the boot prints, so a claim here can be
checked against a serial log rather than believed.

The rule the whole table is read against: a numbered call carries no authority.
What a call may do is decided by the handle it names and the rights on that
handle, and a call that names no handle is ambient authority by definition. The
last section is the calls that still name none.

| # | call | names | decided by | test |
| --- | --- | --- | --- | --- |
| 0 | `EXIT` | nothing | a thread may always end itself | `thread: its process gave up handles` |
| 1 | `YIELD` | nothing | no authority is needed to give up the CPU | — |
| 21 | `IPC_CALL` | an endpoint | the endpoint handle carries `READ` and `WRITE` | `ipc: done, back on the boot thread`; refused: `stranger: refused 0x8` |
| 22 | `IPC_RECV` | an endpoint | the token must name a call that arrived on this server | `ipc: the server answered` |
| 23 | `IPC_REPLY` | an outstanding call | the token must be this server's, and unanswered | `peer: the call answered 1` |
| 24 | `IPC_TRANSFER` | a handle, and the thread it is for | the sender's handle carries `TRANSFER`, the rights narrow, and the receiver's table must have room | `ipc: a handle crossed into another process 1`; refused: `ipc: a transfer without TRANSFER, -13 is EACCES`; nothing leaked: `ipc: the refused transfer left the references alone 1` |
| 25 | `IPC_CALL_HANDLE` | an endpoint, and a buffer for the handle that comes back | the endpoint handle as for 21; the handle that arrives is the one the transfer installed in the receiver's table | `peer: the handle the answer carried is 2`, `peer: bytes read through the handle 100`; refused: `peer: a handle it was never given, -9 is EBADF` |
| 30 | `FILE_OPEN` | a path on the volume | no handle is named, and none is needed: the call answers a new handle carrying `READ` and `TRANSFER`, and that handle is the authority from then on | `files: a read through a READ handle 1` |
| 31 | `FILE_READ` | an open file | the handle carries `READ` | `peer: bytes read through the handle 100`, `peer: the sum of those bytes 12142`; refused: `peer: a handle it was never given, -9 is EBADF` |
| 32 | `FILE_CLOSE` | an open file | the handle must be this process's and live; closing it frees the slot and bumps its generation | `cap: the object is gone at the last close 1` |
| 33 | `FILE_LIST` | the volume's root directory | **nothing: the call names no handle** | see the last section |
| 34 | `FILE_SEEK` | an open file | the handle carries `READ` | `peer: seek back to the start 0` |
| 35 | `FILE_WRITE` | an open file | the handle carries `WRITE` | `files: a write through a READ handle, 0 is a DEFECT and -13 is EACCES -13`, and the volume is unchanged: `files: the byte on the volume after the refused write is unchanged 1` |
| 36 | `FILE_CREATE` | a path | no handle is named; the call answers a handle carrying `READ`, `WRITE` and `TRANSFER` | the file tests that write a fixture and read it back |
| 37 | `MEMORY_MAP` | a memory object | the handle carries `MAP_READ`, and `MAP_WRITE` for a writable map | `memory: the holder counts frames 2`; refused: `stranger: no handle of its own maps, only the placed one`, `stranger: the object without MAP_READ, refused 0x8` |
| 40 | `WINDOW_CREATE` | nothing | the owner is the process the kernel says is running, never an argument, and the maker gets every right over its own surface | `window: a read map through the same handle 1` |
| 41 | `WINDOW_ATTACH` | a surface | the handle carries `MAP_READ`, and `MAP_WRITE` when the map is writable | `window: a writable map through a MAP_READ handle, -13 is EACCES -13`, `window: a read map through the same handle 1` |
| 42 | `WINDOW_PRESENT` | a surface | the handle carries `CONTROL` | the desktop's own present calls |
| 43 | `WINDOW_INFO` | a surface | the handle carries `MAP_READ` | `window: a handle this process does not hold, -9 is EBADF -9` |
| 44 | `WINDOW_COUNT` | nothing | **nothing: the call names no handle** | see the last section |
| 60 | `DEBUG_WRITE` | the serial port | **nothing: every process may write to it** | every program's own lines |

## What is still ambient, and what would close it

Three calls name no handle, and each is listed rather than fixed here because
closing it needs an object that does not exist yet.

**`FILE_LIST` (33).** It answers the volume's root directory to any caller. The
fix is a directory or volume object with its own handle, so that listing is a
right on an object rather than a property of being able to make a syscall. Until
there is one, this is the one file call that a process with no handles can use.

**`WINDOW_COUNT` (44).** It answers how many surfaces exist. Nothing in either
repository calls it, so the cheapest honest fix is to give it a handle like the
other four window calls, or to stop allocating the number. It is not fixed in
this commit because a call no program makes is not worth a boot to prove, and it
is not deleted because a number in the table is a contract.

**`DEBUG_WRITE` (60).** Every program writes its own evidence to the serial port,
which is what makes the boot's checks readable and what the peer program's proof
rests on. It is ambient on purpose, it carries no authority over any object, and
the port it names is the debug one. A release kernel would compile it out or
route it through a capability like everything else.

## The rule for the next call added

A new numbered call that names no handle needs a paragraph here saying why, and
a test that shows what a process without the handle cannot do. That paragraph is
the difference between an inventory and a list.
