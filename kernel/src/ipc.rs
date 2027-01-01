//! Endpoints and memory objects on top of the switch: a call blocks, a reply
//! wakes, a handle that was closed stops working, and a handle names one object
//! of one kind.
//!
//! Everything here is a local in `kernel_main` except the handle tables, which
//! live inside `Ipc` and are therefore part of the same object.
//!
//! A table belongs to a process, not to a thread. A handle is a right the
//! process holds: every thread in it can name the object with the same number,
//! and a thread that closes one has closed it for its siblings. There is one
//! process in this kernel today - nothing can make a second one - so
//! `thread_process` maps every thread to process 0 and `new_process` exists
//! only so the boundary can be exercised before there is an address space to
//! put behind it.
//!
//! One table names every kind of object, so the kind is part of the entry and
//! dispatch is a match. A memory object handed to a call is refused by name
//! rather than read as an endpoint index.

use abi::ipc::{Endpoints, Handle, HandleTable, IpcError, Reply, Rights};
use abi::memory::{Access, Memory, MemoryObject};
use abi::space::AddressSpace;
use abi::thread::MAX_THREADS;

use crate::files::File;
use crate::thread::Scheduler;

/// The most objects of any kind the kernel can name at once.
const MAX_OBJECTS: usize = 8;
const MAX_CALLS: usize = 4;
/// The most processes the kernel can have at once. One is used. The number is
/// here so the table has a shape instead of a special case.
pub const MAX_PROCESSES: usize = 4;

struct Endpoint {
    server: usize,
    waiting: bool,
    /// The uid of the process that made it. A handle is a right, and a right
    /// belongs to somebody.
    owner: u32,
}

struct Call {
    endpoint: usize,
    caller: usize,
    /// The handle the server answered with, if it answered with one. It is in
    /// the caller's table already by the time this is set.
    reply_handle: Option<Handle>,
    request: u64,
    reply: u64,
    answered: bool,
    /// Set when a server receives the call, so the record stays alive until it
    /// answers: the token has to name something.
    taken: bool,
}

/// What a handle can name. The table does not care which; the kernel does.
enum Object {
    Endpoint(Endpoint),
    Memory { object: MemoryObject, access: Access, owner: u32 },
    /// A window's surface. The index is the window table's, and the owner is
    /// the kernel's record of which process made it - not an argument.
    Window { index: usize, owner: u32 },
    /// An open file. The file's own state - its position, its size - lives in
    /// the object, so two handles to one file share one position, which is what
    /// a descriptor means everywhere else. What a holder may do with it is the
    /// rights on the handle, not a flag in here.
    File { file: File, owner: u32 },
    /// An open connection. Its sequence numbers live here, so two handles to one
    /// connection share one stream - the same reason a file's position lives in
    /// the object. What a holder may do with it is the rights on the handle:
    /// READ is receive and WRITE is send, and nothing else is a connection.
    Connection { connection: crate::drivers::net::Connection, owner: u32 },
}

impl Object {
    /// Who made the object. Provenance, not authority: the handle is what says
    /// what may be done with an object, and the maker's uid decides nothing on
    /// its own. It is here for the refusal a program reads and for an audit
    /// later, and nothing refuses a handle because of it.
    fn owner(&self) -> u32 {
        match self {
            Object::Endpoint(endpoint) => endpoint.owner,
            Object::Memory { owner, .. } => *owner,
            Object::File { owner, .. } => *owner,
            Object::Window { owner, .. } => *owner,
            Object::Connection { owner, .. } => *owner,
        }
    }
}

/// One object and the count of handles naming it.
///
/// The count lives with the object, not in the tables, because the object is
/// what has to outlive them: two processes holding the same endpoint are two
/// handles over one object, and the object goes away when the second one does.
struct Held {
    object: Object,
    /// How many handles name this object across every process. Never zero
    /// while the slot is occupied: a slot at zero is freed in the same step.
    refs: u32,
}

/// What a process holds. A process is one handle table until there are address
/// spaces to put in it.
#[derive(Clone, Copy)]
struct Process {
    /// Who this process acts for. One user on this machine, uid zero, and a
    /// second process that is not that user: a permission with only one user is
    /// a rule nobody can break, which is a rule nobody can prove.
    uid: u32,
    handles: HandleTable,
    /// What this process can name by address. The mechanism is the ABI's; this
    /// is the kernel keeping one per process, which is what the page tables
    /// will become a copy of.
    space: AddressSpace,
}

pub struct Ipc {
    objects: [Option<Held>; MAX_OBJECTS],
    calls: [Option<Call>; MAX_CALLS],
    processes: [Option<Process>; MAX_PROCESSES],
    /// The process each thread acts for. A thread the kernel has not placed is
    /// in process 0, which is the only one that exists.
    thread_process: [usize; MAX_THREADS],
}

impl Default for Ipc {
    fn default() -> Self {
        Self::new()
    }
}

impl Ipc {
    pub const fn new() -> Ipc {
        let mut processes = [None; MAX_PROCESSES];
        processes[0] = Some(Process {
            uid: 0,
            handles: HandleTable::new(),
            space: AddressSpace::new(0),
        });
        Ipc {
            objects: [const { None }; MAX_OBJECTS],
            calls: [const { None }; MAX_CALLS],
            processes,
            thread_process: [0; MAX_THREADS],
        }
    }

    /// The process a thread acts for, as a number, for the parts of the kernel
    /// that keep something per process and are not the handle table.
    pub fn process_index(&self, thread: usize) -> usize {
        self.thread_process.get(thread).copied().unwrap_or(0)
    }

    /// Who a thread acts for.
    fn uid_of(&self, thread: usize) -> Option<u32> {
        self.process_of(thread).map(|process| process.uid)
    }

    /// The process a thread acts for.
    fn process_of(&self, thread: usize) -> Option<&Process> {
        let process = *self.thread_process.get(thread)?;
        self.processes.get(process)?.as_ref()
    }

    fn process_of_mut(&mut self, thread: usize) -> Option<&mut Process> {
        let process = *self.thread_process.get(thread)?;
        self.processes.get_mut(process)?.as_mut()
    }

    /// The process a process index names.
    ///
    /// Every table operation whose name ends in `_in` takes one of these, and
    /// every one that does not takes a thread index. They are different
    /// numbers for the same program - thread 12 was in process 3 when this was
    /// written - and handing one where the other belongs reads a different
    /// process's table, which is how a receiver's handle resolved to the
    /// boot's own memory object.
    fn process_at(&self, process: usize) -> Option<&Process> {
        self.processes.get(process)?.as_ref()
    }

    fn process_at_mut(&mut self, process: usize) -> Option<&mut Process> {
        self.processes.get_mut(process)?.as_mut()
    }

    /// The user a process index names.
    fn uid_at(&self, process: usize) -> Option<u32> {
        self.process_at(process).map(|process| process.uid)
    }

    /// The object a handle names, if the thread's process holds it.
    fn resolve(&self, thread: usize, handle: Handle) -> Result<usize, IpcError> {
        let index = self
            .process_of(thread)
            .and_then(|process| process.handles.resolve(handle))
            .ok_or(IpcError::BadHandle)?;
        // The object must still be there: a handle whose object was freed names
        // nothing, whatever its number says.
        match self.objects.get(index).and_then(|object| object.as_ref()) {
            Some(_) => Ok(index),
            None => Err(IpcError::BadHandle),
        }
    }

    /// The endpoint a handle names. A handle that names something else is not a
    /// missing handle: it is the wrong kind, and saying so is the difference
    /// between a program's bug and a program's guess.
    fn resolve_endpoint(&self, thread: usize, handle: Handle) -> Result<usize, IpcError> {
        let (index, rights) = self.resolve_with(thread, handle)?;
        if !rights.contains(Rights::READ.union(Rights::WRITE)) {
            return Err(IpcError::NotPermitted);
        }
        match self.objects[index].as_ref().map(|held| &held.object) {
            Some(Object::Endpoint(_)) => Ok(index),
            _ => Err(IpcError::WrongType),
        }
    }

    fn endpoint(&self, index: usize) -> Option<&Endpoint> {
        match self.objects.get(index)?.as_ref()?.object {
            Object::Endpoint(ref endpoint) => Some(endpoint),
            _ => None,
        }
    }

    fn endpoint_mut(&mut self, index: usize) -> Option<&mut Endpoint> {
        match self.objects.get_mut(index)?.as_mut()?.object {
            Object::Endpoint(ref mut endpoint) => Some(endpoint),
            _ => None,
        }
    }

    /// The object a handle names, with the rights the handle carries. The one
    /// place a handle is resolved, so the one place a generation is checked and
    /// the one place ownership is checked: a check in each operation is a check
    /// somebody forgets in the operation they add next.
    fn resolve_with(&self, thread: usize, handle: Handle) -> Result<(usize, Rights), IpcError> {
        self.resolve_in(self.process_index(thread), handle)
    }

    /// The same, for a caller holding a process index: the table is that
    /// process's, and the user it acts for is that process's.
    fn resolve_in(&self, process: usize, handle: Handle) -> Result<(usize, Rights), IpcError> {
        if self.process_at(process).is_none() {
            crate::memory::print_line("ipc: no process ", process, "");
            return Err(IpcError::BadHandle);
        }
        let (index, rights) = self
            .process_at(process)
            .and_then(|process| process.handles.entry(handle))
            .ok_or(IpcError::BadHandle)?;
        // The object must still be there, and nothing else is asked of it here:
        // what may be done with it is on the handle, and the maker's uid is
        // provenance rather than permission.
        match self.objects.get(index).and_then(|held| held.as_ref()) {
            Some(_) => Ok((index, rights)),
            None => Err(IpcError::BadHandle),
        }
    }

    /// Installs an open file as an object this process holds by handle. The
    /// rights are the caller's to choose; a read-only open is READ and
    /// TRANSFER, a created file adds WRITE.
    pub fn install_file(
        &mut self,
        holder: usize,
        file: File,
        rights: Rights,
    ) -> Result<Handle, IpcError> {
        self.install_file_in(self.process_index(holder), file, rights)
    }

    /// Installs an open file in the table of the process named by a process
    /// index. This is the form a syscall uses, because a program's authority
    /// is its process's table and a syscall holds a process, not a thread.
    pub fn install_file_in(
        &mut self,
        process: usize,
        file: File,
        rights: Rights,
    ) -> Result<Handle, IpcError> {
        if self.process_at(process).is_none() {
            crate::memory::print_line("ipc: no process to install in ", process, "");
            return Err(IpcError::BadHandle);
        }
        let owner = self.uid_at(process).unwrap_or(0);
        self.install_in(process, Object::File { file, owner }, rights)
    }

    /// Give a process a handle to a connection. The rights are the authority:
    /// a handle with READ may receive, one with WRITE may send, and a handle
    /// with neither is a connection a program can hold but not use.
    pub fn install_connection_in(
        &mut self,
        process: usize,
        connection: crate::drivers::net::Connection,
        rights: Rights,
    ) -> Result<Handle, IpcError> {
        if self.process_at(process).is_none() {
            crate::memory::print_line("ipc: no process to install in ", process, "");
            return Err(IpcError::BadHandle);
        }
        let owner = self.uid_at(process).unwrap_or(0);
        self.install_in(process, Object::Connection { connection, owner }, rights)
    }

    /// The connection a handle names, if it names one and carries the rights
    /// asked for. The refusal is the same shape as the file one, and it says
    /// which of the two it was: a missing handle is not a handle of the wrong
    /// kind, and a program's bug is not a program's guess.
    pub fn connection_mut_in(
        &mut self,
        process: usize,
        handle: Handle,
        rights: Rights,
    ) -> Result<&mut crate::drivers::net::Connection, IpcError> {
        let (index, held_rights) = self.resolve_in(process, handle)?;
        if !held_rights.contains(rights) {
            return Err(IpcError::NotPermitted);
        }
        let held = self.objects[index].as_mut().ok_or(IpcError::BadHandle)?;
        match held.object {
            Object::Connection { ref mut connection, .. } => Ok(connection),
            _ => Err(IpcError::WrongType),
        }
    }

    /// The file a handle names, if it names one and the handle carries every
    /// right asked for. This is the whole of the file authorization: the handle
    /// says what may be done, and the object says what is done to.
    pub fn file_mut(
        &mut self,
        thread: usize,
        handle: Handle,
        rights: Rights,
    ) -> Result<&mut File, IpcError> {
        self.file_mut_in(self.process_index(thread), handle, rights)
    }

    /// The same, for the table of the process named by a process index.
    pub fn file_mut_in(
        &mut self,
        process: usize,
        handle: Handle,
        rights: Rights,
    ) -> Result<&mut File, IpcError> {
        let (index, held) = self.resolve_in(process, handle)?;
        if !held.contains(rights) {
            crate::memory::print_line("ipc: file refused, rights on the handle ", held.bits() as usize, "");
            crate::memory::print_line("ipc: file refused, rights asked for ", rights.bits() as usize, "");
            crate::memory::print_line("ipc: file refused, handle ", handle as usize, "");
            crate::memory::print_line("ipc: file refused, process ", process, "");
            crate::memory::print_line("ipc: file refused, object ", index, "");
            crate::memory::print_line("ipc: file refused, the object's maker ", self.objects[index].as_ref().map(|held| held.object.owner() as usize).unwrap_or(0), "");
            return Err(IpcError::NotPermitted);
        }
        match self.objects.get_mut(index).and_then(|held| held.as_mut()) {
            Some(Held {
                object: Object::File { file, .. },
                ..
            }) => Ok(file),
            _ => Err(IpcError::WrongType),
        }
    }

    /// Makes a window for the calling process and installs it as an object.
    /// The owner is the process the thread acts for: a program cannot name
    /// another process as the owner of a surface it made.
    pub fn create_window(&mut self, thread: usize) -> Result<Handle, IpcError> {
        let owner = self.uid_of(thread).unwrap_or(0);
        let index = crate::windows::create(owner as u64);
        if index < 0 {
            return Err(IpcError::NoRoom);
        }
        // The maker gets every right there is over its own surface: read it,
        // write it, and say a frame is ready.
        self.install(
            thread,
            Object::Window {
                index: index as usize,
                owner,
            },
            Rights::MAP_READ
                .union(Rights::MAP_WRITE)
                .union(Rights::CONTROL)
                .union(Rights::TRANSFER),
        )
    }

    /// The window a handle names, if it names one and carries every right
    /// asked for. A compositor maps a window with MAP_READ and never gets
    /// MAP_WRITE, which is the whole of the boundary between the two.
    pub fn window(&self, thread: usize, handle: Handle, rights: Rights) -> Result<usize, IpcError> {
        self.window_in(self.process_index(thread), handle, rights)
    }

    /// The same, for the table of the process named by a process index.
    pub fn window_in(
        &self,
        process: usize,
        handle: Handle,
        rights: Rights,
    ) -> Result<usize, IpcError> {
        let (index, held) = self.resolve_in(process, handle)?;
        if !held.contains(rights) {
            return Err(IpcError::NotPermitted);
        }
        match self.objects.get(index).and_then(|held| held.as_ref()) {
            Some(Held {
                object: Object::Window { index, .. },
                ..
            }) => Ok(*index),
            _ => Err(IpcError::WrongType),
        }
    }

    /// A second handle to the object `handle` names, carrying at most the
    /// rights the first one carries. This is attenuation: the new handle's
    /// rights are the intersection of what the caller holds and what it asks
    /// for, so a holder can hand itself or another a narrower handle and can
    /// never widen one. The object gains a reference, because there are now two
    /// handles naming it.
    pub fn attenuate(
        &mut self,
        thread: usize,
        handle: Handle,
        rights: Rights,
    ) -> Result<Handle, IpcError> {
        self.attenuate_in(self.process_index(thread), handle, rights)
    }

    /// The same, for the table of the process named by a process index.
    pub fn attenuate_in(
        &mut self,
        process: usize,
        handle: Handle,
        rights: Rights,
    ) -> Result<Handle, IpcError> {
        let (index, held) = self.resolve_in(process, handle)?;
        let narrowed = held.intersect(rights);
        if narrowed.is_empty() {
            return Err(IpcError::NotPermitted);
        }
        let installed = self
            .process_at_mut(process)
            .ok_or(IpcError::BadHandle)?
            .handles
            .insert(index, narrowed)
            .ok_or(IpcError::NoRoom)?;
        if let Some(held) = self.objects[index].as_mut() {
            held.refs = held.refs.saturating_add(1);
        }
        Ok(installed)
    }

    /// Moves a handle into another process's table. The eight steps, in order,
    /// and every one of them happens before anything is committed:
    ///
    /// 1. the sender's handle resolves, or there is nothing to transfer;
    /// 2. the sender holds TRANSFER on it, or it may not leave the process;
    /// 3. the receiver's rights are the sender's rights, capped by the rights
    ///    asked for - a sender cannot pass on what it does not have;
    /// 4. the same intersection is the attenuation: the receiver gets no more
    ///    than the request and no more than the sender;
    /// 5. the receiver's table has room, checked before a reference is taken;
    /// 6. the object gains a reference, because a second handle names it;
    /// 7. the receiver's handle is installed, which is the commit;
    /// 8. if the install fails anyway, the reference is released and the
    ///    sender's table is untouched.
    pub fn transfer(
        &mut self,
        from: usize,
        handle: Handle,
        to: usize,
        rights: Rights,
    ) -> Result<Handle, IpcError> {
        // 1, 2
        let (index, held) = self.resolve_with(from, handle)?;
        if !held.contains(Rights::TRANSFER) {
            return Err(IpcError::NotPermitted);
        }
        // 3, 4
        let narrowed = held.intersect(rights);
        if narrowed.is_empty() {
            return Err(IpcError::NotPermitted);
        }
        // A transfer is between processes; inside one the handle already works.
        if self.process_index(from) == self.process_index(to) {
            return Err(IpcError::CrossProcess);
        }
        // 5
        let room = self
            .process_of(to)
            .map(|process| process.handles.has_room())
            .unwrap_or(false);
        if !room {
            return Err(IpcError::NoRoom);
        }
        // 6
        if let Some(held) = self.objects[index].as_mut() {
            held.refs = held.refs.saturating_add(1);
        }
        // 7
        let installed = self
            .process_of_mut(to)
            .and_then(|process| process.handles.insert(index, narrowed));
        match installed {
            Some(installed) => Ok(installed),
            // 8
            None => {
                self.release(index);
                Err(IpcError::NoRoom)
            }
        }
    }

    /// Gives up a handle in `thread`'s process, and frees the object when it
    /// was the last reference to it.
    pub fn close(&mut self, thread: usize, handle: Handle) -> Result<(), IpcError> {
        self.close_in(self.process_index(thread), handle)
    }

    /// The same, for the table of the process named by a process index.
    pub fn close_in(&mut self, process: usize, handle: Handle) -> Result<(), IpcError> {
        let index = self
            .process_at_mut(process)
            .and_then(|process| process.handles.remove(handle))
            .ok_or(IpcError::BadHandle)?;
        self.release(index);
        Ok(())
    }

    /// Closes every handle `thread`'s process holds, and frees every object
    /// that had no other reference. A process that ends takes its handles with
    /// it: without this, every reference a dying process held is leaked and the
    /// objects it named are never reclaimed.
    pub fn close_all(&mut self, thread: usize) -> usize {
        let mut closed = 0;
        loop {
            let handle = match self.process_of(thread).and_then(|process| process.handles.first())
            {
                Some(handle) => handle,
                None => break,
            };
            if self.close_in(self.process_index(thread), handle).is_err() {
                break;
            }
            closed += 1;
        }
        closed
    }

    /// How many handles name the object `handle` names. The boot's own checks
    /// use it to prove a refused transfer leaked nothing; nothing else does.
    pub fn refs_of(&self, thread: usize, handle: Handle) -> Option<u32> {
        self.refs_in(self.process_index(thread), handle)
    }

    /// The same, for the table of the process named by a process index.
    pub fn refs_in(&self, process: usize, handle: Handle) -> Option<u32> {
        let (index, _) = self.resolve_in(process, handle).ok()?;
        self.objects.get(index).and_then(|held| held.as_ref()).map(|held| held.refs)
    }

    /// Drops one reference to the object in `index`, and frees the slot when it
    /// was the last one. The slot is what a handle number names, so freeing it
    /// here is what makes the next object take a different slot rather than
    /// inherit a name a program still holds.
    fn release(&mut self, index: usize) {
        let Some(held) = self.objects.get_mut(index).and_then(|held| held.as_mut()) else {
            return;
        };
        held.refs = held.refs.saturating_sub(1);
        if held.refs == 0 {
            // A surface goes back when the last handle to it does: the window
            // table has four slots and no other way to get one back.
            if let Object::Window { index: window, .. } = &held.object {
                crate::windows::release(*window);
            }
            self.objects[index] = None;
        }
    }

    /// The lowest handle this thread's process holds, for a thread that holds
    /// one and has no other way to learn the number.
    pub fn first_handle(&self, thread: usize) -> Option<Handle> {
        self.process_of(thread)
            .and_then(|process| process.handles.first())
    }

    /// Puts a thread in a process of its own. There is no address space to go
    /// with it, so this is a second handle table and nothing else: it exists so
    /// that a handle which would have to cross a process boundary can be
    /// refused by something that has actually tried it.
    pub fn new_process(&mut self, thread: usize, uid: u32) -> Result<usize, IpcError> {
        if thread >= MAX_THREADS {
            return Err(IpcError::BadHandle);
        }
        let process = (1..MAX_PROCESSES)
            .find(|process| self.processes[*process].is_none())
            .ok_or(IpcError::NoRoom)?;
        self.processes[process] = Some(Process {
            uid,
            handles: HandleTable::new(),
            space: AddressSpace::new(process),
        });
        self.thread_process[thread] = process;
        Ok(process)
    }

    /// A free object slot, the handle that names it in `holder`'s process, and
    /// one reference to the object. The handle is installed before the object
    /// is, so a table with no room leaves no object behind.
    fn install(&mut self, holder: usize, object: Object, rights: Rights) -> Result<Handle, IpcError> {
        self.install_in(self.process_index(holder), object, rights)
    }

    fn install_in(
        &mut self,
        process: usize,
        object: Object,
        rights: Rights,
    ) -> Result<Handle, IpcError> {
        let index = (0..MAX_OBJECTS)
            .find(|index| self.objects[*index].is_none())
            .ok_or(IpcError::NoRoom)?;
        let handle = self
            .process_at_mut(process)
            .ok_or(IpcError::BadHandle)?
            .handles
            .insert(index, rights)
            .ok_or(IpcError::NoRoom)?;
        self.objects[index] = Some(Held { object, refs: 1 });
        Ok(handle)
    }

    fn create_for(&mut self, creator: usize, server: usize) -> Result<Handle, IpcError> {
        if server >= MAX_THREADS {
            return Err(IpcError::NoRoom);
        }
        let owner = self.uid_of(creator).unwrap_or(0);
        // An endpoint's holder may call it and receive from it, and may hand it
        // on. Nothing else: control of an endpoint belongs to the thread that
        // serves it, which is a different handle this version does not make.
        self.install(
            creator,
            Object::Endpoint(Endpoint {
                server,
                waiting: false,
                owner,
            }),
            Rights::READ.union(Rights::WRITE).union(Rights::TRANSFER),
        )
    }

    fn create_object_for(
        &mut self,
        creator: usize,
        frames: &[u64],
        access: Access,
    ) -> Result<Handle, IpcError> {
        let mut object = MemoryObject::new();
        for frame in frames {
            if !object.add(*frame) {
                return Err(IpcError::NoRoom);
            }
        }
        let owner = self.uid_of(creator).unwrap_or(0);
        // The rights follow the access the creator asked for: a read-only
        // object is not handed out with a writable mapping right.
        let mut rights = Rights::MAP_READ.union(Rights::TRANSFER);
        if access.may_write() {
            rights = rights.union(Rights::MAP_WRITE).union(Rights::WRITE);
        }
        self.install(creator, Object::Memory { object, access, owner }, rights)
    }
}

/// The scheduler and the endpoints together: an endpoint operation needs both,
/// because blocking is a scheduler decision.
pub struct System {
    pub sched: Scheduler,
    pub ipc: Ipc,
}

impl Default for System {
    fn default() -> Self {
        Self::new()
    }
}

impl System {
    pub const fn new() -> System {
        System {
            sched: Scheduler::new(),
            ipc: Ipc::new(),
        }
    }
}

impl Endpoints for System {
    fn create(&mut self, server: usize) -> Result<Handle, IpcError> {
        let creator = self.sched.current();
        self.ipc.create_for(creator, server)
    }

    fn grant(&mut self, handle: Handle, slot: usize) -> Result<Handle, IpcError> {
        let caller = self.sched.current();
        // The caller has to hold it before it can give it away, and that check
        // runs first so a thread cannot use a grant to probe another process's
        // table.
        self.ipc.resolve_endpoint(caller, handle)?;
        if slot >= MAX_THREADS {
            return Err(IpcError::NoRoom);
        }
        if self.ipc.thread_process[slot] != self.ipc.thread_process[caller] {
            // A grant across processes is the one thing this version does not
            // do. It is refused by name rather than left half written, because
            // a right that arrived without a message would have to be found in
            // the receiver's table by guessing.
            return Err(IpcError::CrossProcess);
        }
        // Same process, so the table is shared and the receiver already holds
        // it. The number is valid in that table, which is what the receiver
        // needs; nothing else has to happen.
        Ok(handle)
    }

    fn call(&mut self, handle: Handle, request: u64) -> Result<u64, IpcError> {
        let caller = self.sched.current();
        let endpoint = self.ipc.resolve_endpoint(caller, handle)?;
        let slot = (0..MAX_CALLS)
            .find(|slot| self.ipc.calls[*slot].is_none())
            .ok_or(IpcError::NoRoom)?;
        let server = self.ipc.endpoint(endpoint).ok_or(IpcError::BadHandle)?.server;
        self.ipc.calls[slot] = Some(Call {
            endpoint,
            caller,
            reply_handle: None,
            request,
            reply: 0,
            answered: false,
            taken: false,
        });
        // The server may already be waiting for work; if it is, it is off the
        // run queue and needs putting back on it.
        if let Some(endpoint_state) = self.ipc.endpoint_mut(endpoint) {
            if endpoint_state.waiting {
                endpoint_state.waiting = false;
                self.sched.wake(server);
            }
        }
        self.sched.block_current();
        // Woken by the reply. The record is still here, on this thread's stack
        // frame, so the answer is read out of it now.
        let call = self.ipc.calls[slot].take().ok_or(IpcError::NoCall)?;
        if !call.answered {
            return Err(IpcError::NoCall);
        }
        Ok(call.reply)
    }

    fn call_with_handle(&mut self, handle: Handle, request: u64) -> Result<(u64, Handle), IpcError> {
        let caller = self.sched.current();
        let endpoint = self.ipc.resolve_endpoint(caller, handle)?;
        let slot = (0..MAX_CALLS)
            .find(|slot| self.ipc.calls[*slot].is_none())
            .ok_or(IpcError::NoRoom)?;
        let server = self.ipc.endpoint(endpoint).ok_or(IpcError::BadHandle)?.server;
        self.ipc.calls[slot] = Some(Call {
            endpoint,
            caller,
            reply_handle: None,
            request,
            reply: 0,
            answered: false,
            taken: false,
        });
        if let Some(endpoint_state) = self.ipc.endpoint_mut(endpoint) {
            if endpoint_state.waiting {
                endpoint_state.waiting = false;
                self.sched.wake(server);
            }
        }
        self.sched.block_current();
        let call = self.ipc.calls[slot].take().ok_or(IpcError::NoCall)?;
        if !call.answered {
            return Err(IpcError::NoCall);
        }
        // The handle is already in this process's table: the server's reply
        // moved it there before the caller was woken.
        match call.reply_handle {
            Some(handle) => Ok((call.reply, handle)),
            None => Err(IpcError::NoCall),
        }
    }

    fn reply_with_handle(
        &mut self,
        token: Reply,
        reply: u64,
        handle: Handle,
        rights: Rights,
    ) -> Result<(), IpcError> {
        let me = self.sched.current();
        let slot = Self::slot_of(token).ok_or(IpcError::NoCall)?;
        let (endpoint, caller) = match self.ipc.calls.get(slot).and_then(|call| call.as_ref()) {
            Some(call) => (call.endpoint, call.caller),
            None => return Err(IpcError::NoCall),
        };
        let server = self
            .ipc
            .endpoint(endpoint)
            .map(|endpoint| endpoint.server)
            .ok_or(IpcError::NoCall)?;
        if server != me {
            return Err(IpcError::NotServer);
        }
        // The transfer happens first: if it fails, the call stays unanswered and
        // the server can try again or answer without a handle. Nothing is half
        // delivered.
        let installed = self.ipc.transfer(me, handle, caller, rights)?;
        let call = self.ipc.calls[slot].as_mut().ok_or(IpcError::NoCall)?;
        if call.answered {
            return Err(IpcError::AlreadyAnswered);
        }
        if !call.taken {
            return Err(IpcError::NoCall);
        }
        call.answered = true;
        call.reply = reply;
        call.reply_handle = Some(installed);
        self.sched.wake(caller);
        Ok(())
    }

    fn recv(&mut self) -> Result<(u64, Reply), IpcError> {
        loop {
            let me = self.sched.current();
            let pending = (0..MAX_CALLS).find(|slot| {
                self.ipc.calls[*slot]
                    .as_ref()
                    .map(|call| {
                        !call.answered
                            && !call.taken
                            && self
                                .ipc
                                .endpoint(call.endpoint)
                                .map(|endpoint| endpoint.server == me)
                                .unwrap_or(false)
                    })
                    .unwrap_or(false)
            });
            if let Some(slot) = pending {
                let call = self.ipc.calls[slot].as_mut().ok_or(IpcError::NoCall)?;
                call.taken = true;
                return Ok((call.request, Self::token(slot)));
            }
            // Nothing to serve: say so on every endpoint this thread serves, and
            // give up the CPU until a call arrives.
            let mut waiting = false;
            for index in 0..MAX_OBJECTS {
                if let Some(endpoint) = self.ipc.endpoint_mut(index) {
                    if endpoint.server == me {
                        endpoint.waiting = true;
                        waiting = true;
                    }
                }
            }
            if !waiting {
                return Err(IpcError::BadHandle);
            }
            self.sched.block_current();
        }
    }

    fn reply(&mut self, token: Reply, reply: u64) -> Result<(), IpcError> {
        let me = self.sched.current();
        let slot = Self::slot_of(token).ok_or(IpcError::NoCall)?;
        // Read the endpoint before taking the call mutably: the borrow checker
        // is right that looking it up afterwards would be two borrows at once.
        let endpoint = self
            .ipc
            .calls
            .get(slot)
            .and_then(|call| call.as_ref())
            .map(|call| call.endpoint)
            .ok_or(IpcError::NoCall)?;
        let server = self
            .ipc
            .endpoint(endpoint)
            .map(|endpoint| endpoint.server)
            .ok_or(IpcError::NoCall)?;
        // The token is not a capability on its own: only the server of the
        // endpoint the call arrived on may answer it.
        if server != me {
            return Err(IpcError::NotServer);
        }
        let call = self.ipc.calls[slot].as_mut().ok_or(IpcError::NoCall)?;
        if call.answered {
            return Err(IpcError::AlreadyAnswered);
        }
        if !call.taken {
            return Err(IpcError::NoCall);
        }
        call.answered = true;
        call.reply = reply;
        let caller = call.caller;
        self.sched.wake(caller);
        Ok(())
    }

    fn transfer(&mut self, handle: Handle, to: usize, rights: Rights) -> Result<Handle, IpcError> {
        let from = self.sched.current();
        self.ipc.transfer(from, handle, to, rights)
    }

    fn close(&mut self, handle: Handle) -> Result<(), IpcError> {
        let me = self.sched.current();
        let index = self
            .ipc
            .process_of_mut(me)
            .and_then(|process| process.handles.remove(handle))
            .ok_or(IpcError::BadHandle)?;
        // The handle is gone; the object goes when the last handle to it does.
        self.ipc.release(index);
        Ok(())
    }
}

impl Memory for System {
    fn create_object(&mut self, frames: &[u64], access: Access) -> Result<Handle, IpcError> {
        let creator = self.sched.current();
        self.ipc.create_object_for(creator, frames, access)
    }

    fn grant_object(
        &mut self,
        handle: Handle,
        thread: usize,
        access: Access,
    ) -> Result<Handle, IpcError> {
        let caller = self.sched.current();
        let index = self.ipc.resolve(caller, handle)?;
        // A handle to an endpoint is not a memory object, and saying so beats
        // reading the endpoint as frames.
        match self.ipc.objects[index].as_ref().map(|held| &held.object) {
            Some(Object::Memory { access: held, .. }) => {
                if !held.covers(access) {
                    // The holder cannot give away a wider right than it has.
                    return Err(IpcError::CrossProcess);
                }
            }
            _ => return Err(IpcError::WrongType),
        }
        if thread >= MAX_THREADS {
            return Err(IpcError::NoRoom);
        }
        if self.ipc.thread_process[thread] != self.ipc.thread_process[caller] {
            return Err(IpcError::CrossProcess);
        }
        Ok(handle)
    }

    fn object_frames(&self, handle: Handle) -> Result<usize, IpcError> {
        let me = self.sched.current();
        let (index, rights) = self.ipc.resolve_with(me, handle)?;
        if !rights.contains(Rights::MAP_READ) {
            return Err(IpcError::NotPermitted);
        }
        match self.ipc.objects[index].as_ref().map(|held| &held.object) {
            Some(Object::Memory { object, .. }) => Ok(object.len()),
            _ => Err(IpcError::WrongType),
        }
    }

    fn map_object(&mut self, handle: Handle, space: usize) -> Result<usize, IpcError> {
        let me = self.sched.current();
        // The handle's rights decide what the map may do. The object's own
        // access is what it was made with; a handle attenuated to reading maps
        // it read-only even when the object could be written.
        let (index, rights) = self.ipc.resolve_with(me, handle)?;
        if !rights.contains(Rights::MAP_READ) {
            return Err(IpcError::NotPermitted);
        }
        let writable = rights.contains(Rights::MAP_WRITE);
        // One address space, so the frames are already where they are and the
        // answer is the frame itself. The argument is accepted and unused on
        // purpose: a map with no space in its signature is the thing stage 3
        // would have to unpick.
        let _ = space;
        // Copied out of the object before the space is borrowed: the object
        // table and the process table are two fields of the same struct, and
        // holding a reference into one while writing the other is exactly the
        // borrow this reads around.
        let (base, access, pages) = match self.ipc.objects[index].as_ref().map(|held| &held.object) {
            Some(Object::Memory { object, access, .. }) => {
                let base = object
                    .frames()
                    .first()
                    .map(|frame| *frame as usize)
                    .ok_or(IpcError::BadHandle)?;
                let _ = access;
                (base, if writable { Access::ReadWrite } else { Access::ReadOnly }, object.len().max(1))
            }
            _ => return Err(IpcError::WrongType),
        };
        if let Some(process) = self.ipc.process_of_mut(me) {
            // A space is measured in pages, so the range is recorded from the
            // page the object starts in. The address handed back is the object's
            // own, which is not necessarily the page's: the kernel stack is not
            // page aligned and never was.
            let page = abi::space::PAGE as usize;
            let aligned = base & !(page - 1);
            let covered = (base - aligned) + pages * page;
            let pages = covered.div_ceil(page);
            process
                .space
                .map(aligned as u64, pages, index, access)
                .map_err(|_| IpcError::NoRoom)?;
        }
        Ok(base)
    }

    fn space_lookup(&self, address: usize) -> Option<(usize, Access)> {
        let me = self.sched.current();
        self.ipc.process_of(me)?.space.lookup(address as u64)
    }

    fn object_access(&self, handle: Handle) -> Result<Access, IpcError> {
        let me = self.sched.current();
        let index = self.ipc.resolve(me, handle)?;
        match self.ipc.objects[index].as_ref().map(|held| &held.object) {
            Some(Object::Memory { access, .. }) => Ok(*access),
            _ => Err(IpcError::WrongType),
        }
    }
}

impl System {
    /// The process the running thread acts for. Everything per process is
    /// looked up through this, so there is one answer to "which process".
    pub fn current_process(&self) -> usize {
        self.ipc.process_index(self.sched.current())
    }

    /// Installs an open file in a process's table and answers the handle.
    pub fn install_file(
        &mut self,
        holder: usize,
        file: File,
        rights: Rights,
    ) -> Result<Handle, IpcError> {
        self.ipc.install_file(holder, file, rights)
    }

    /// Installs an open file in a process's table, named by process index: the
    /// form a syscall uses, because a syscall acts for a process.
    pub fn install_file_in(
        &mut self,
        process: usize,
        file: File,
        rights: Rights,
    ) -> Result<Handle, IpcError> {
        self.ipc.install_file_in(process, file, rights)
    }

    /// Makes a window for the calling process and answers its handle.
    pub fn create_window(&mut self) -> Result<Handle, IpcError> {
        let thread = self.sched.current();
        self.ipc.create_window(thread)
    }

    /// The window a handle names, if the handle carries the rights asked for.
    pub fn window(&self, handle: Handle, rights: Rights) -> Result<usize, IpcError> {
        let thread = self.sched.current();
        self.ipc.window(thread, handle, rights)
    }

    /// Moves a handle into another thread's process.
    pub fn transfer(&mut self, handle: Handle, to: usize, rights: Rights) -> Result<Handle, IpcError> {
        let from = self.sched.current();
        self.ipc.transfer(from, handle, to, rights)
    }

    /// How many handles name the object this handle names.
    pub fn refs_of(&self, handle: Handle) -> Option<u32> {
        let thread = self.sched.current();
        self.ipc.refs_of(thread, handle)
    }

    /// The file a handle names, if the handle carries the rights asked for.
    pub fn file_mut(
        &mut self,
        thread: usize,
        handle: Handle,
        rights: Rights,
    ) -> Result<&mut File, IpcError> {
        self.ipc.file_mut(thread, handle, rights)
    }

    /// The same, for the table of the process named by a process index.
    pub fn file_mut_in(
        &mut self,
        process: usize,
        handle: Handle,
        rights: Rights,
    ) -> Result<&mut File, IpcError> {
        self.ipc.file_mut_in(process, handle, rights)
    }

    fn token(slot: usize) -> Reply {
        slot as Reply + 1
    }

    fn slot_of(token: Reply) -> Option<usize> {
        let slot = token.checked_sub(1)? as usize;
        (slot < MAX_CALLS).then_some(slot)
    }
}
