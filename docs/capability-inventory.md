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

## The eighteen security tests, and where each one's line is

The specification lists eighteen, and asks for both directions of each: the path
that should work, and the path that should not. Every line below is printed by the
boot on a stick image; the label is what to grep the serial log for.

| # | test | the line |
| --- | --- | --- |
| 1 | a process cannot use another process's handle | `stranger: refused 0x8` and `ipc: the receiver's writable map, -13 is EACCES` - the stranger holds a number that names an object in another table and is refused |
| 2 | guessing a handle does not grant access | `window: a handle this process does not hold, -9 is EBADF -9`, and the peer program's `peer: a handle it was never given, -9 is EBADF -9` |
| 3 | read-only handles reject writes with EACCES | `files: a write through a READ handle, 0 is a DEFECT and -13 is EACCES -13` |
| 4 | denied writes do not modify the object | `files: the byte on the volume after the refused write is unchanged 1` |
| 5 | rights cannot be escalated during transfer | `cap: escalation during transfer succeeded 0` - the receiver asked for every right and got the sender's narrowed set |
| 6 | rights attenuation works | `window: a writable map through a MAP_READ handle, -13 is EACCES -13` and `window: a read map through the same handle 1` |
| 7 | missing TRANSFER rejects transfer | `ipc: a transfer without TRANSFER, -13 is EACCES -13` |
| 8 | closing the sender's handle does not invalidate the receiver's | `ipc: the sender's close left the receiver's handle working 1`, and from a real program `peer: bytes read again after the giver exited 100` |
| 9 | closing the final reference destroys the object | `cap: the object is gone at the last close 1` |
| 10 | stale handles never access newly allocated objects | `test: 10 the stale handle names nothing after its slot was reused 1` and `test: 10 the handle at that slot is a different number and works 1` |
| 11 | failed transfers do not leak references | `ipc: the refused transfer left the references alone 1`, and `cap: and it left the references alone 1` |
| 12 | failed allocations leave process tables consistent | `test: 12 the table filled at 0x8`, `test: 12 every handle made before the refusal closes 1`, `test: 12 the table takes a handle again 1` |
| 13 | a process with UID 0 but no capability cannot access protected objects | `cap: a process with no handle is refused 1` - the process is uid 0 and holds nothing |
| 14 | windows::attach rejects unauthorized mappings | `window: a writable map through a MAP_READ handle, -13 is EACCES -13` |
| 15 | windows::create prevents owner impersonation | `test: 15 a surface made by uid 0 records uid 0 1` and `test: 15 a surface made by uid 1 records uid 1, and nothing passed a number 1` - the call takes no owner |
| 16 | legacy alias_into cannot be reached in production | `tools/check-no-bypass.sh`: `check-no-bypass: absent, alias_into`, and the same for the other removed name |
| 17 | filesystem authorization is per handle, not global | `test: 17 the same number in another process is refused 1` and `test: 17 and the process holding the handle reads it 1` |
| 18 | process termination releases all its handles safely | `cap: the ending process gave up handles 1` and `cap: another process ending left this one's handle working 1` |

One thing that looks like a bypass and is not: `File.writable` in `kernel/src/files.rs`.
It records how the file was opened - a created file is writable, an opened one is
not - and `files::write` refuses with EACCES when it is false. It can only refuse:
the right to write is asked of the handle first, in `file_mut_in`, so a file opened
read-only cannot be written through any handle, and no handle can make a read-only
open writable. It is the second lock on a door that is already locked, and the tests
above are what say the first lock is the one that works.
