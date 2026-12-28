//! Endpoints on top of the switch: a call blocks, a reply wakes, and a handle
//! that was closed stops working.
//!
//! Everything here is a local in `kernel_main` except the per-slot handle
//! tables, which live inside `Ipc` and are therefore part of the same object.

use abi::ipc::{Endpoints, Handle, IpcError, Reply};
use abi::thread::MAX_THREADS;

use crate::thread::Scheduler;

const MAX_ENDPOINTS: usize = 4;
const MAX_CALLS: usize = 4;
const HANDLES_PER_THREAD: usize = 4;

struct Endpoint {
    server: usize,
    handle: Handle,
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

pub struct Ipc {
    endpoints: [Option<Endpoint>; MAX_ENDPOINTS],
    calls: [Option<Call>; MAX_CALLS],
    /// Which endpoints each thread holds a handle to. This is the authority: a
    /// handle number that is not in the caller's own row does not resolve.
    held: [[bool; MAX_ENDPOINTS]; MAX_THREADS],
}

impl Default for Ipc {
    fn default() -> Self {
        Self::new()
    }
}

impl Ipc {
    pub const fn new() -> Ipc {
        Ipc {
            endpoints: [const { None }; MAX_ENDPOINTS],
            calls: [const { None }; MAX_CALLS],
            held: [[false; MAX_ENDPOINTS]; MAX_THREADS],
        }
    }

    /// The handle number an endpoint index is known by. One-based, so zero is
    /// never a handle.
    fn number(index: usize) -> Handle {
        index as Handle + 1
    }

    /// The endpoint a handle names, if this thread holds it.
    fn resolve(&self, slot: usize, handle: Handle) -> Result<usize, IpcError> {
        if slot >= MAX_THREADS || handle == 0 {
            return Err(IpcError::BadHandle);
        }
        let index = (handle - 1) as usize;
        if index >= MAX_ENDPOINTS || !self.held[slot][index] {
            return Err(IpcError::BadHandle);
        }
        if self.endpoints[index].is_none() {
            return Err(IpcError::BadHandle);
        }
        Ok(index)
    }

    /// The only handle this thread holds, for a thread that holds one.
    pub fn first_handle(&self, slot: usize) -> Option<Handle> {
        if slot >= MAX_THREADS {
            return None;
        }
        (0..MAX_ENDPOINTS).find(|index| self.held[slot][*index]).map(Self::number)
    }

    fn create_for(&mut self, creator: usize, server: usize) -> Result<Handle, IpcError> {
        if server >= MAX_THREADS {
            return Err(IpcError::NoRoom);
        }
        let index = (0..MAX_ENDPOINTS)
            .find(|index| self.endpoints[*index].is_none())
            .ok_or(IpcError::NoRoom)?;
        let handle = Self::number(index);
        self.endpoints[index] = Some(Endpoint {
            server,
            handle,
            waiting: false,
        });
        self.held[server][index] = true;
        // Whoever created it holds it too, which is what lets the kernel hand
        // the handle to the thread that will call it.
        self.held[creator][index] = true;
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
        let index = self.ipc.resolve(caller, handle)?;
        if slot >= MAX_THREADS {
            return Err(IpcError::NoRoom);
        }
        self.ipc.held[slot][index] = true;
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
        let index = self.ipc.resolve(me, handle)?;
        self.ipc.held[me][index] = false;
        Ok(())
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
