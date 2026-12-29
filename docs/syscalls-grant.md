# A grant: what it transfers, who can drop it, and what dies with the sender

Written 29 Dec 2026, before the code, as the design note for the one part of the
syscall interface that is not a move.

## What a grant transfers

A capability is the right to invoke one object. A grant moves a *copy of that
right* into a slot in another thread's table. It does not move the object, it
does not move the caller's own handle, and it does not share a reference count
between the two: after a grant there are two independent rights, and either can
be dropped without touching the other.

What the receiver gets is a number, and the number is only meaningful in its own
table. `Endpoints::grant(handle, slot)` names the receiver by thread index. The
table belongs to a process, so a receiver in the caller's own process already
holds the number and the call succeeds without changing anything, which is the
honest answer rather than a no-op standing in for one. A receiver in another
process is refused with `CrossProcess`. Either way the receiver learns the
number out of band, because there is no channel yet to tell it any other way.

What it must not become: a share of one counter. If closing one holder's copy
invalidated the other's, a grant would be a loan and every server would have to
track who else holds its endpoint. It is a copy.

## Who can drop it

The holder, by `close`, and nobody else. Not the granter: once granted, the
right is the receiver's, and a sender that can revoke is a sender that can make
a receiver fail at a random moment.

The kernel drops every right a thread holds when that thread exits, which is the
only other way a right disappears.

An endpoint with no holders left is not destroyed: its server may still be
blocked in `recv`, and a server that is waiting for a call that can never come
is a state the kernel must be able to name rather than crash on. Today `recv`
loops on the scheduler, so the honest statement is that a server with no callers
waits forever, and the first version does not detect it.

## What happens to a handle in flight when the sender dies

Nothing is in flight. A call blocks its caller: `call` does not return until the
server replies, so there is no message in a queue to be orphaned.

What can happen is the caller dying *during* a call, which in this kernel means
its thread is torn down while a `Call` record names it. The rule:

- the call record is destroyed with the caller, and the token the server holds
  stops resolving;
- the server's `reply` on that token returns `NoCall`, which is the same answer
  it gets for a token it never had, so a server cannot tell a dead caller from a
  forged token and does not need to;
- the reply value the caller would have received is discarded, because the
  caller no longer exists to receive it.

That is the whole protocol. It is safe because a call is a rendezvous: whoever
is not there at the rendezvous is gone.

## The limit of the first version, stated in the code

The table is per process, and there is one process. `crates/abi/src/ipc.rs`
carries a `HandleTable` per process rather than a `[[bool; 4]; MAX_THREADS]` row
per thread, so a handle is a right the process holds: every thread in it can use
the number, and a thread that closes one has closed it for its siblings. That
is the shape a real capability table has, and it is the reason a grant inside a
process is not a transfer at all - there is nothing to transfer, the receiver
already holds it.

What is still missing is the other side of the boundary. `grant` names the
receiver by thread index, `Ipc::new_process` is a second handle table with no
address space behind it, and a grant that would cross is refused by name
(`CrossProcess`) rather than half performed. The boot path exercises exactly
that refusal and prints the answer, so the limit is a line in the serial log and
not a claim in a comment.

When there are address spaces, three things change and nothing else does:

1. the receiver is named by a process id that a program can be trusted with,
   rather than by a thread index that only the kernel knows;
2. the number has to reach the receiver through a message, so a grant becomes
   part of a message rather than a call of its own;
3. `close` on the last right to an endpoint must wake anyone blocked on it, so
   the "waits forever" line above becomes a defined wakeup.

Until then `grant` is documented as in-process, and the syscall layer does not
expose it at all: a thread cannot grant what it holds to another thread from
ring 3 yet, because there is no way to name the receiver that a program can be
trusted with.
