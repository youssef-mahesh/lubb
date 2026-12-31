//! Endpoints: one synchronous call primitive, and handles as the authority to
//! use it.
//!
//! A call is the only way two threads exchange anything. The caller blocks
//! until the server answers, so there is no queue of replies to reason about
//! and no way to be running while a call is outstanding. The message body is a
//! word for now: there is no address space yet to copy a buffer out of, and a
//! buffer-sized hole in an interface is worse than a word.

/// What a thread holds to reach an endpoint. Zero is never a valid handle.
pub type Handle = u32;

/// What a server gets back from a receive, and the only thing it can answer.
pub type Reply = u64;

/// The most handles one process can hold at once.
pub const HANDLES_PER_PROCESS: usize = 8;

/// The bits of a handle that name the slot. The rest name the generation, so a
/// handle issued before a slot was reused is a different number from the one
/// issued after.
const SLOT_BITS: u32 = 4;
const SLOT_MASK: Handle = (1 << SLOT_BITS) - 1;

/// What a handle permits.
///
/// A handle is a slot number, a generation and this set, and the number alone
/// is not authority: every operation asks for the right it needs and a handle
/// that does not carry it is refused. It is a set rather than a flag because
/// an object that is both readable and writable is one handle, and because
/// attenuation is an intersection rather than a special case.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rights(u32);

impl Rights {
    /// Names the object and nothing else: enough to close it, not enough to
    /// use it.
    pub const NONE: Rights = Rights(0);
    /// Read from the object: a file's bytes, an endpoint's received call.
    pub const READ: Rights = Rights(1 << 0);
    /// Write to the object: a file's bytes, a surface's pixels.
    pub const WRITE: Rights = Rights(1 << 1);
    /// Map the object into a space for reading.
    pub const MAP_READ: Rights = Rights(1 << 2);
    /// Map the object into a space for writing.
    pub const MAP_WRITE: Rights = Rights(1 << 3);
    /// Hand the object to another process in a message. Without it a handle
    /// cannot leave the process it was issued in.
    pub const TRANSFER: Rights = Rights(1 << 4);
    /// Change the object's own metadata: resize a surface, attach a window.
    pub const CONTROL: Rights = Rights(1 << 5);
    /// Every right this version defines.
    pub const ALL: Rights = Rights((1 << 6) - 1);

    pub const fn union(self, other: Rights) -> Rights {
        Rights(self.0 | other.0)
    }

    /// True when every right in `other` is held. Asking for `NONE` is always
    /// true, which is what makes "no extra right needed" a call rather than a
    /// branch at every site.
    pub const fn contains(self, other: Rights) -> bool {
        self.0 & other.0 == other.0
    }

    /// What a receiver may be given: the rights the sender holds, cut down to
    /// what the receiver is allowed. Attenuation is this and only this.
    pub const fn intersect(self, other: Rights) -> Rights {
        Rights(self.0 & other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    /// The rights a set of bits names. A program may ask for any combination;
    /// what it gets is still capped by what the sender holds.
    pub const fn from_bits(bits: u32) -> Rights {
        Rights(bits & Rights::ALL.0)
    }
}

/// One slot of a table: what it names, what the holder may do with it, and the
/// generation that makes a stale handle stale.
///
/// The generation lives in the slot rather than beside the table so that
/// closing a handle and taking another cannot hand out the number the program
/// just gave up. It is bumped on every close, never on open, and it skips zero
/// so that a handle whose slot bits are zero is the only invalid one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Slot {
    live: bool,
    index: usize,
    rights: Rights,
    generation: u32,
}

impl Slot {
    const EMPTY: Slot = Slot {
        live: false,
        index: 0,
        rights: Rights::NONE,
        generation: 0,
    };
}

/// One process's handle table: the authority a thread needs before it can name
/// an object.
///
/// The table belongs to a process, not to a thread. A handle is a right the
/// process holds, every thread in it can use the number, and a thread that
/// closes one has closed it for its siblings - which is what a program that
/// opens a file before it starts its workers expects.
///
/// It is a table of rights and generations, not a reference count: two
/// processes holding the same object hold it independently, each with its own
/// rights, and closing it in one does not take it away from the other. The
/// count that keeps an object alive lives in the kernel, with the object.
///
/// Nothing here knows what an object is: `insert` is handed an index and the
/// rights the caller has, and gives back the number that names it. That is why
/// the table can be tested on the host while the objects it names cannot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HandleTable {
    slots: [Slot; HANDLES_PER_PROCESS],
}

impl Default for HandleTable {
    fn default() -> Self {
        Self::new()
    }
}

impl HandleTable {
    pub const fn new() -> HandleTable {
        HandleTable {
            slots: [Slot::EMPTY; HANDLES_PER_PROCESS],
        }
    }

    /// Puts `object` in the lowest free slot with `rights` and returns the
    /// handle naming it. The lowest and not the next one round: a program that
    /// closes a handle and takes another gets a slot back, which is what
    /// anything that has ever looped over open and close expects. The number is
    /// not the one it gave up: the slot's generation moved on.
    pub fn insert(&mut self, object: usize, rights: Rights) -> Option<Handle> {
        let slot = (0..HANDLES_PER_PROCESS).find(|slot| !self.slots[*slot].live)?;
        let entry = &mut self.slots[slot];
        entry.live = true;
        entry.index = object;
        entry.rights = rights;
        Some(Self::encode(slot, entry.generation))
    }

    /// What this handle names, if it names anything. A handle that was closed,
    /// one this table never issued, one from before its slot was reused, and
    /// zero all name nothing.
    pub fn resolve(&self, handle: Handle) -> Option<usize> {
        self.entry(handle).map(|(index, _)| index)
    }

    /// What this handle names and what it may do with it.
    pub fn entry(&self, handle: Handle) -> Option<(usize, Rights)> {
        let (slot, generation) = Self::decode(handle)?;
        let entry = self.slots.get(slot)?;
        if !entry.live || entry.generation != generation {
            return None;
        }
        Some((entry.index, entry.rights))
    }

    /// The rights this handle carries, if it is a handle this table issued and
    /// has not closed.
    pub fn rights(&self, handle: Handle) -> Option<Rights> {
        self.entry(handle).map(|(_, rights)| rights)
    }

    /// True when the handle is live and carries every right asked for.
    pub fn permits(&self, handle: Handle, rights: Rights) -> bool {
        self.rights(handle)
            .map(|held| held.contains(rights))
            .unwrap_or(false)
    }

    /// Gives up a handle and returns what it named. The slot is free afterwards
    /// and the next insert takes it, with a generation that no handle issued
    /// before can match.
    pub fn remove(&mut self, handle: Handle) -> Option<usize> {
        let (slot, generation) = Self::decode(handle)?;
        let entry = self.slots.get_mut(slot)?;
        if !entry.live || entry.generation != generation {
            return None;
        }
        entry.live = false;
        entry.rights = Rights::NONE;
        entry.generation = entry.generation.wrapping_add(1);
        Some(entry.index)
    }

    /// The lowest handle this table holds, for a thread that holds one and has
    /// no other way to learn its number.
    pub fn first(&self) -> Option<Handle> {
        (0..HANDLES_PER_PROCESS)
            .find(|slot| self.slots[*slot].live)
            .map(|slot| Self::encode(slot, self.slots[slot].generation))
    }

    /// How many handles the process holds.
    pub fn count(&self) -> usize {
        self.slots.iter().filter(|entry| entry.live).count()
    }

    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// Whether a handle could be installed right now. A transfer asks this
    /// before it takes a reference, so a receiver with no room refuses the
    /// transfer before anything has changed rather than half way through.
    pub fn has_room(&self) -> bool {
        self.slots.iter().any(|entry| !entry.live)
    }

    fn encode(slot: usize, generation: u32) -> Handle {
        (generation << SLOT_BITS) | (slot as Handle + 1)
    }

    /// Zero is never a handle: its slot bits are zero.
    fn decode(handle: Handle) -> Option<(usize, u32)> {
        let slot = handle & SLOT_MASK;
        if slot == 0 {
            return None;
        }
        let slot = (slot - 1) as usize;
        if slot >= HANDLES_PER_PROCESS {
            return None;
        }
        Some((slot, handle >> SLOT_BITS))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IpcError {
    /// Not a handle this thread holds, or one it has closed.
    BadHandle,
    /// The call this token names belongs to a different server.
    NotServer,
    /// There is no call for this token.
    NoCall,
    /// This call has already been answered.
    AlreadyAnswered,
    /// No room left for another endpoint, another outstanding call, or
    /// another handle in the table.
    NoRoom,
    /// The handle would have to cross into another process, which the first
    /// version does not do: a handle moves in a message, and there is no
    /// address space yet to copy one out of.
    CrossProcess,
    /// The handle names an object of the wrong kind: a memory object handed to
    /// a call, or an endpoint handed to a map.
    WrongType,
    /// The handle names an object this process does not own. The handle is
    /// real and the object is real; the right to use it is not there.
    NotPermitted,
}

/// The kernel's side of the ABI for endpoints. The syscall layer calls this.
pub trait Endpoints {
    /// Makes an endpoint whose server is the thread in `server`.
    fn create(&mut self, server: usize) -> Result<Handle, IpcError>;
    /// Gives another thread a handle to an endpoint. The caller must hold it.
    ///
    /// In this version the table belongs to a process and there is one process,
    /// so a thread in it already holds what the caller holds: the call succeeds
    /// and changes nothing, and the receiver names the object with the same
    /// number. Naming a thread in another process is refused with
    /// `CrossProcess` rather than half done.
    fn grant(&mut self, handle: Handle, slot: usize) -> Result<Handle, IpcError>;
    /// Calls an endpoint and blocks until the server answers.
    fn call(&mut self, handle: Handle, request: u64) -> Result<u64, IpcError>;
    /// Waits for a call on any endpoint this thread serves, and blocks if there
    /// is nothing waiting.
    fn recv(&mut self) -> Result<(u64, Reply), IpcError>;
    /// Answers the call this token came from.
    fn reply(&mut self, token: Reply, reply: u64) -> Result<(), IpcError>;
    /// Gives up a handle. Using it afterwards is refused.
    fn close(&mut self, handle: Handle) -> Result<(), IpcError>;
    /// Moves a handle into another process's table, with rights no wider than
    /// the sender holds and no wider than `rights`. The receiver gets a handle
    /// of its own; the sender keeps the one it had until it closes it.
    ///
    /// This is the only way a handle crosses a process boundary. Everything it
    /// needs is checked before anything is changed, so a refusal leaves both
    /// tables exactly as they were.
    fn transfer(&mut self, handle: Handle, to: usize, rights: Rights) -> Result<Handle, IpcError>;
    /// Calls an endpoint and waits for an answer that carries a handle. The
    /// handle arrives in the caller's own table, with rights the server could
    /// not widen, and it is the caller's from then on: the server closing its
    /// own does not take it away.
    fn call_with_handle(&mut self, handle: Handle, request: u64) -> Result<(u64, Handle), IpcError>;
    /// Answers a call with a handle for the caller. The transfer happens before
    /// the answer is delivered, so a transfer that fails leaves the call
    /// unanswered rather than half answered.
    fn reply_with_handle(
        &mut self,
        token: Reply,
        reply: u64,
        handle: Handle,
        rights: Rights,
    ) -> Result<(), IpcError>;
}
