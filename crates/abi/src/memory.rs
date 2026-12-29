//! Memory objects: frames with a name, and the right that comes with it.
//!
//! An object is the only way one address space can read memory it did not
//! allocate, so what is handed around is the right to the frames, not the
//! frames themselves. Nothing here maps anything: this is the object and the
//! permission decision, which is the part that can be decided and tested
//! without a machine. The mapping is stage 2, and it needs an address space.

use crate::ipc::{Handle, IpcError};

/// What a holder may do with the frames an object names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

impl Access {
    /// Whether a holder of this right may write.
    pub fn may_write(self) -> bool {
        matches!(self, Access::ReadWrite)
    }

    /// Whether `self` is at least as wide as `other`. A grant narrows and never
    /// widens, so this is the whole of the check that stops a read-only holder
    /// from handing out a writable right.
    pub fn covers(self, other: Access) -> bool {
        match (self, other) {
            (Access::ReadWrite, _) => true,
            (Access::ReadOnly, Access::ReadOnly) => true,
            (Access::ReadOnly, Access::ReadWrite) => false,
        }
    }
}

/// The most frames one object may name. A display buffer is two, at 2 MiB.
pub const MAX_FRAMES: usize = 16;

/// A run of physical frames with a name. The creator decides what the first
/// grant says; everything after it is narrowing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MemoryObject {
    frames: [u64; MAX_FRAMES],
    len: usize,
}

impl Default for MemoryObject {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryObject {
    pub const fn new() -> MemoryObject {
        MemoryObject {
            frames: [0; MAX_FRAMES],
            len: 0,
        }
    }

    /// Adds a frame. False when the object is full, so a caller cannot silently
    /// lose one.
    pub fn add(&mut self, frame: u64) -> bool {
        if self.len == MAX_FRAMES {
            return false;
        }
        self.frames[self.len] = frame;
        self.len += 1;
        true
    }

    /// The frames, in the order they were added.
    pub fn frames(&self) -> &[u64] {
        &self.frames[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// What a receiver is given. The creator chooses the right here; after this
    /// the only operation is narrowing.
    pub fn grant(&self, access: Access) -> Grant {
        Grant { access }
    }
}

/// What a receiver holds: a right, and nothing that can widen it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Grant {
    access: Access,
}

impl Grant {
    pub fn access(self) -> Access {
        self.access
    }

    pub fn may_write(self) -> bool {
        self.access.may_write()
    }

    /// Hands on a narrower right. `None` when the request is wider than what
    /// this holder has: a holder cannot give away what it was not given.
    pub fn narrow(self, access: Access) -> Option<Grant> {
        if self.access.covers(access) {
            Some(Grant { access })
        } else {
            None
        }
    }
}

/// The kernel's side of memory objects. The syscall layer and the boot path
/// call this; `Ipc` implements it.
///
/// None of these map anything. They name frames and hand out the right to them,
/// which is the part that needs no address space.
pub trait Memory {
    /// Names `frames` as an object and returns the handle that names it in the
    /// caller's process.
    fn create_object(&mut self, frames: &[u64], access: Access) -> Result<Handle, IpcError>;
    /// Gives another thread the right to the object this handle names. Refused
    /// across a process boundary until a message can carry the number.
    fn grant_object(
        &mut self,
        handle: Handle,
        thread: usize,
        access: Access,
    ) -> Result<Handle, IpcError>;
    /// How many frames the object behind this handle has. Fails when the caller
    /// does not hold the handle, which is the whole point of asking.
    fn object_frames(&self, handle: Handle) -> Result<usize, IpcError>;
    /// What the object behind this handle may be used for.
    fn object_access(&self, handle: Handle) -> Result<Access, IpcError>;
    /// Maps the object this handle names into `space` and returns the address
    /// the first frame begins at.
    ///
    /// The space argument is the seam. There is one address space today and the
    /// kernel ignores the value, but a caller that has to pass it is a caller
    /// that stage 3 does not have to rewrite, and a kernel that has to accept
    /// it is a kernel that already knows which space it is answering for.
    fn map_object(&mut self, handle: Handle, space: usize) -> Result<usize, IpcError>;

    /// What this thread's address space has at `address`: the object behind it
    /// and the right to it, or nothing. An address outside every mapping names
    /// nothing, which is the answer a process that was granted nothing gets.
    fn space_lookup(&self, address: usize) -> Option<(usize, Access)>;
}
