# ADR 0004: the handle is the authority, not the maker's user number

- **Status:** accepted
- **Date:** 31 December 2026
- **Decision owner:** Youssef Mahesh
- **Applies to:** `youssef-mahesh/lubb`, at `kernel/src/ipc.rs`
- **Supersedes:** the ownership comparison that `resolve` and `resolve_with` made
  between an object's creator uid and the caller's uid.
- **Not mirrored.** It is about how the kernel decides who may use an object, and
  ghimd holds no kernel. `docs/adr/README.md` records that.

## Context

Every object in the kernel records the uid of the process that made it, and every
handle is resolved in one place that compared the two: an object made by uid 0,
reached by a process whose uid was 1, was refused with `NotPermitted` even when
that process held a real handle to it with the right on it.

That comparison looked like the boundary and was not. Two processes with the same
uid passed it whatever they held, and a handle that a message had legitimately
carried into another user's process failed it. The rule the kernel actually
enforces is the one the table makes: a handle names an object, the handle carries
rights, and the operation asks the handle for the right it needs. A second rule on
top of that is a rule that either repeats the first or contradicts it.

It also hid a defect. While the comparison was there, a handle that resolved in the
wrong process's table was refused by the ownership rule before anything said which
table it had been read from, so a table mix-up and a permission refusal printed the
same thing. With the comparison gone, the rights on the handle are the only answer,
and a wrong table shows up as a wrong set of rights with the object named.

## Decision

`resolve` and `resolve_with` check that the handle is live and that its object
still exists. They do not compare the object's maker with the caller's user. What
may be done with an object is decided by the rights on the handle, in the operation
that does it.

An object keeps the uid of the process that made it. It is provenance: it says who
to ask, it appears in the refusal a program reads, and it is what an audit log
would record. It decides nothing.

`Process` keeps its uid. It is the identity a future file-permission layer or a
login would use, and the boot's own checks still make a second process with a
different uid to prove that two processes are two processes.

## Consequences

A handle that a message carries into another process works for the receiver, with
the rights the sender narrowed it to, whatever the two processes' uids are. That is
what a capability is, and without it the transfer work was a demonstration that
could not be used.

The negative check in the boot changes shape. It used to be "a handle to another
user's object is refused"; it is now "a handle that arrived with the right to hand
it on and not the right to map it is refused a map", which is the same refusal
with a reason that can be tested by the thing being tested.

Nothing here is a claim about users. A kernel that later wants uid-based access
control puts it where the objects are created or opened, as a check on the open,
and not on every use of a handle afterwards.
