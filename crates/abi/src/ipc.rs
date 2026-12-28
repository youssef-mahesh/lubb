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
    /// No room left for another endpoint or another outstanding call.
    NoRoom,
}

/// The kernel's side of the ABI for endpoints. The syscall layer calls this.
pub trait Endpoints {
    /// Makes an endpoint whose server is the thread in `server`.
    fn create(&mut self, server: usize) -> Result<Handle, IpcError>;
    /// Gives another thread a handle to an endpoint. The caller must hold it.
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
