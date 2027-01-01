# A connection a program can hold

The browser has a TLS client that produces a correct ClientHello and nowhere to
send it. This is the piece between them: how a program gets a TCP connection out
of the kernel, what it may do with it, and what proves it works.

It is written before the code because the shape is the decision, and the wrong
shape is expensive to undo: a second way to reach the network, or a syscall that
takes an address instead of a handle, would be a second authority model beside
the one the capability work already built.

## What exists today

- `kernel/src/drivers/net.rs` brings the card up at boot and runs one chain -
  ARP, DHCP, ICMP, DNS, a TCP handshake, a GET, 512 bytes - then returns. The
  `Card` it built is a local in `start()`, and the network is gone when `start()`
  returns. That is a boot proof, not a service.
- The syscall table (`kernel/src/syscall.rs`) is a number in `rax` and four
  arguments. Files and windows already work this way: `FILE_OPEN` (30) returns a
  handle, `FILE_READ`/`FILE_WRITE` take one, and the handle is checked against the
  calling process before anything happens. `WINDOW_CREATE` (40) returns a handle
  the program presents with.
- A handle is an index into the process's table with rights attached, and the
  check is the same one a capability invocation makes. So the authority question
  for a socket is already answered by the shape that exists: a connection is a
  handle, and a program can only use the one it was given.

## The shape

Three numbers, beside the file and window numbers rather than in a new namespace:

| number | call | returns |
| --- | --- | --- |
| 50 | `NET_CONNECT(host, port)` | a connection handle, or a negative error |
| 51 | `NET_SEND(handle, bytes, length)` | bytes written, or an error |
| 52 | `NET_RECV(handle, buffer, length)` | bytes read, 0 for end of stream, `EAGAIN` for nothing yet |
| 53 | `NET_CLOSE(handle)` | 0, or an error |

- **A handle, never an address.** The program never sees an IP address, a MAC, or
  the card. `NET_CONNECT` resolves the name in the kernel because the DNS client
  and the routing table are there; the program asks for a name and a port.
- **The rights are the point.** A connection handle carries send and receive and
  nothing else: no right to close another program's connection, no right to
  reach the card, no right to change the address. The first test is the negative
  one - a program that was never given the handle gets `EBADF`, and one given a
  read-only connection cannot send.
- **Blocking is a decision, not a default.** `NET_RECV` returning `EAGAIN` rather
  than blocking keeps the frame loop alive: a program that blocks inside a
  syscall stops drawing, and the desktop is the same kernel. The browser polls
  the handle from its own loop, which is what `mbedtls_ssl_set_bio` expects when
  its receive callback returns `WANT_READ`.

## Where the card lives

`net.rs` keeps the card and the stack after boot instead of dropping them: one
static `Network` holding the `Card`, the lease, and a small table of connections
keyed by handle. The poll happens where the timer interrupt already runs, so a
frame that arrives while the program is drawing is still received; a program's
`NET_RECV` then takes a frame that is already in the queue rather than pumping
the card itself.

That is the part with a real cost: the card is currently polled by a function
that returns, and an interrupt-driven receive path is the difference between a
network that works and one that loses frames while the compositor paints. The
first version may poll from the timer tick and say so; the measurement that
matters is dropped frames under a page load, and it gets written down either way.

## What proves it

Not a syscall returning zero. A program, in ring 3, that:

1. asks for `example.com` on port 80;
2. sends the same `GET / HTTP/1.1` the kernel sends at boot;
3. prints the status line it reads back;
4. and then does the same over TLS, with the ClientHello that
   `prog/browser/port/tls.c` already builds, against `example.com:443`, printing
   the negotiated version and cipher suite.

The first two lines are the same evidence the kernel's own chain prints, which is
what makes it a comparison rather than a claim. The third is the handshake the
plan in `ghimd/docs/tls.md` is waiting for.

## What this does not do

- No listening sockets, no UDP to a program, no raw packets: nothing needs them
  yet, and each is authority this system would have to justify.
- No multiple cards, and no IPv6.
- No per-program bandwidth or connection limits. A program that opens a thousand
  connections gets a thousand connections until something says otherwise, and
  that is a defect to fix before a browser ships, not after.
