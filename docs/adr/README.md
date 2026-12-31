# Architecture decision records

One file per decision, numbered in the order they were taken. The number is the
name: `0002-uefi-only.md` is ADR 0002.

| ADR | Decision | Lives in |
| --- | --- | --- |
| [0001](0001-licence-mit.md) | MIT as the licence of Ghimd and Lubb | **both** repositories, as an identical pair |
| [0002](0002-uefi-only.md) | UEFI only in this release | **lubb only** |
| [0003](0003-abi-carried-twice.md) | The security-relevant ABI is carried twice, and checked | **lubb only** |
| [0004](0004-the-handle-is-the-authority.md) | The handle is the authority, not the maker's user number | **lubb only** |

ADR 0001 is mirrored: `ghimd/docs/adr/0001-licence-mit.md` and
`lubb/docs/adr/0001-licence-mit.md` are the same file, and a change to one is a
change to both. ADR 0002 is not mirrored, on purpose: it is about the kernel's
boot hand-over, and ghimd builds no image, so there is nothing for the other
repository to record.

Anything that compares the two `docs/adr/` trees should read this table rather
than assume every ADR exists twice. ADRs numbered from 0002 on are per-repository
unless their own header says otherwise.
