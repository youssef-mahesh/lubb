//! Endpoints on top of the switch: a call blocks, a reply wakes, and a handle
//! that was closed stops working.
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

use abi::ipc::{Endpoints, Handle, HandleTable, IpcError, Reply};
use abi::thread::MAX_THREADS;

use crate::thread::Scheduler;

const MAX_ENDPOINTS: usize = 4;
const MAX_CALLS: usize = 4;
/// The most processes the kernel can have at once. One is used. The number is
/// here so the table has a shape instead of a special case.
const MAX_PROCESSES: usize = 4;

struct Endpoint {
    server: usize,
    waiting: bool,
}

struct Call {
    endpoint: usize,
    caller: usize,
    request: u64,
    reply: u64,
    answered: bool,
    /// Set when a server receives the call, so the record stays alive until it
    /// answers: the token has to name something.
    taken: bool,
}

/// What a process holds. A process is one handle table until there are address
/// spaces to put in it.
#[derive(Clone, Copy)]
struct Process {
    handles: HandleTable,
}

pub struct Ipc {
    endpoints: [Option<Endpoint>; MAX_ENDPOINTS],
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
            handles: HandleTable::new(),
        });
        Ipc {
            endpoints: [const { None }; MAX_ENDPOINTS],
            calls: [const { None }; MAX_CALLS],
            processes,
            thread_process: [0; MAX_THREADS],
        }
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

    /// The endpoint a handle names, if the thread's process holds it.
    fn resolve(&self, thread: usize, handle: Handle) -> Result<usize, IpcError> {
        let index = self
            .process_of(thread)
            .and_then(|process| process.handles.resolve(handle))
            .ok_or(IpcError::BadHandle)?;
        if self
            .endpoints
            .get(index)
            .map(|endpoint| endpoint.is_none())
            .unwrap_or(true)
        {
            return Err(IpcError::BadHandle);
        }
        Ok(index)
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
    pub fn new_process(&mut self, thread: usize) -> Result<usize, IpcError> {
        if thread >= MAX_THREADS {
            return Err(IpcError::BadHandle);
        }
        let process = (1..MAX_PROCESSES)
            .find(|process| self.processes[*process].is_none())
            .ok_or(IpcError::NoRoom)?;
        self.processes[process] = Some(Process {
            handles: HandleTable::new(),
        });
        self.thread_process[thread] = process;
        Ok(process)
    }

    /// Which process a thread acts for. The kernel has no way to ask for this
    /// yet; the boot path uses it to print what the table did.
    pub fn process_of_thread(&self, thread: usize) -> Option<usize> {
        self.thread_process.get(thread).copied()
    }

    fn create_for(&mut self, creator: usize, server: usize) -> Result<Handle, IpcError> {
        if server >= MAX_THREADS {
            return Err(IpcError::NoRoom);
        }
        let index = (0..MAX_ENDPOINTS)
            .find(|index| self.endpoints[*index].is_none())
            .ok_or(IpcError::NoRoom)?;
        let handle = self
            .process_of_mut(creator)
            .ok_or(IpcError::BadHandle)?
            .handles
            .insert(index)
            .ok_or(IpcError::NoRoom)?;
        self.endpoints[index] = Some(Endpoint {
            server,
            waiting: false,
        });
        Ok(handle)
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
        self.ipc.resolve(caller, handle)?;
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
        let endpoint = self.ipc.resolve(caller, handle)?;
        let slot = (0..MAX_CALLS)
            .find(|slot| self.ipc.calls[*slot].is_none())
            .ok_or(IpcError::NoRoom)?;
        let server = self.ipc.endpoints[endpoint]
            .as_ref()
            .ok_or(IpcError::BadHandle)?
            .server;
        self.ipc.calls[slot] = Some(Call {
            endpoint,
            caller,
            request,
            reply: 0,
            answered: false,
            taken: false,
        });
        // The server may already be waiting for work; if it is, it is off the
        // run queue and needs putting back on it.
        if let Some(endpoint_state) = self.ipc.endpoints[endpoint].as_mut() {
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

    fn recv(&mut self) -> Result<(u64, Reply), IpcError> {
        loop {
            let me = self.sched.current();
            let pending = (0..MAX_CALLS).find(|slot| {
                self.ipc.calls[*slot]
                    .as_ref()
                    .map(|call| {
                        !call.answered
                            && !call.taken
                            && self.ipc.endpoints[call.endpoint]
                                .as_ref()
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
            for index in 0..MAX_ENDPOINTS {
                if let Some(endpoint) = self.ipc.endpoints[index].as_mut() {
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
        let call = self.ipc.calls[slot].as_mut().ok_or(IpcError::NoCall)?;
        let server = self.ipc.endpoints[call.endpoint]
            .as_ref()
            .map(|endpoint| endpoint.server)
            .ok_or(IpcError::NoCall)?;
        // The token is not a capability on its own: only the server of the
        // endpoint the call arrived on may answer it.
        if server != me {
            return Err(IpcError::NotServer);
        }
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

    fn close(&mut self, handle: Handle) -> Result<(), IpcError> {
        let me = self.sched.current();
        self.ipc
            .process_of_mut(me)
            .and_then(|process| process.handles.remove(handle))
            .map(|_| ())
            .ok_or(IpcError::BadHandle)
    }
}

impl System {
    fn token(slot: usize) -> Reply {
        slot as Reply + 1
    }

    fn slot_of(token: Reply) -> Option<usize> {
        let slot = token.checked_sub(1)? as usize;
        (slot < MAX_CALLS).then_some(slot)
    }
}
