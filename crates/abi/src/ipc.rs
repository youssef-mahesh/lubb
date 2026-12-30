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

/// One process's handle table: the authority a thread needs before it can name
/// an object.
///
/// The table belongs to a process, not to a thread. A handle is a right the
/// process holds, every thread in it can use the number, and a thread that
/// closes one has closed it for its siblings - which is what a program that
/// opens a file before it starts its workers expects.
///
/// It is a table and not a reference count. Two processes holding the same
/// endpoint hold it independently, and closing it in one does not take it away
/// from the other.
///
/// Nothing here knows what an object is: `insert` is handed an index and gives
/// back the number that names it. That is why the table can be tested on the
/// host while the objects it names cannot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HandleTable {
    entries: [Option<usize>; HANDLES_PER_PROCESS],
}

impl Default for HandleTable {
    fn default() -> Self {
        Self::new()
    }
}

impl HandleTable {
    pub const fn new() -> HandleTable {
        HandleTable {
            entries: [None; HANDLES_PER_PROCESS],
        }
    }

    /// Puts `object` in the lowest free slot and returns the handle naming it.
    /// The lowest and not the next one round: a program that closes a handle
    /// and takes another gets the number back, which is what anything that has
    /// ever looped over open and close expects.
    pub fn insert(&mut self, object: usize) -> Option<Handle> {
        let slot = (0..HANDLES_PER_PROCESS).find(|slot| self.entries[*slot].is_none())?;
        self.entries[slot] = Some(object);
        Some(slot as Handle + 1)
    }

    /// What this handle names, if it names anything. A handle that was closed,
    /// one this table never issued, and zero all name nothing.
    pub fn resolve(&self, handle: Handle) -> Option<usize> {
        self.entries.get(Self::slot(handle)?).copied().flatten()
    }

    /// Gives up a handle and returns what it named. The slot is free afterwards
    /// and the next insert takes it.
    pub fn remove(&mut self, handle: Handle) -> Option<usize> {
        self.entries.get_mut(Self::slot(handle)?)?.take()
    }

    /// The lowest handle this table holds, for a thread that holds one and has
    /// no other way to learn its number.
    pub fn first(&self) -> Option<Handle> {
        (0..HANDLES_PER_PROCESS)
            .find(|slot| self.entries[*slot].is_some())
            .map(|slot| slot as Handle + 1)
    }

    /// How many handles the process holds.
    pub fn count(&self) -> usize {
        self.entries.iter().filter(|entry| entry.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// Zero is never a handle, so it has no slot.
    fn slot(handle: Handle) -> Option<usize> {
        let slot = handle.checked_sub(1)? as usize;
        (slot < HANDLES_PER_PROCESS).then_some(slot)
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
}
