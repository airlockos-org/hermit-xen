//! Native libvchan byte streams, separate from the typed clipboard IPC protocol.
//! A trusted caller selects server and port. The kernel owns one bounded set
//! of mappings/events; bytes are always copied into private application memory.

use super::diagnostics;
use crate::Error;

unsafe extern "C" {
    fn sys_xen_vchan_open(peer: u16, port: u32, deadline: u64) -> i32;
    fn sys_xen_vchan_read(handle: u32, output: *mut u8, capacity: usize) -> i32;
    fn sys_xen_vchan_write(handle: u32, input: *const u8, length: usize) -> i32;
    fn sys_xen_vchan_status(handle: u32) -> i32;
    fn sys_xen_vchan_close(handle: u32) -> i32;
}

/// One non-cloneable native connection. Dropping it retains bounded kernel
/// resources; a failed cleanup must not implicitly replay or allow address reuse.
#[must_use = "close native streams explicitly before discarding their owner"]
pub struct Client {
    /// Exact nonreused lifetime handle, distinct from a port or domain number.
    handle: u32,
}

impl Client {
    /// Connect to one explicitly selected libvchan address before the absolute
    /// deadline. The initial profile requires two native order-12 byte rings.
    /// Missing setup (-2) has no mapping effect; partial/ambiguous setup remains
    /// quarantined and requires domain teardown rather than automatic replay.
    pub fn open(peer: u16, port: u32, deadline: u64) -> Result<Self, Error> {
        match diagnostics::call(
            "vchan.open",
            format_args!("peer={peer} port={port}"),
            Some(deadline),
            Some(-2),
            || unsafe { sys_xen_vchan_open(peer, port, deadline) },
        ) {
            handle if handle > 0 => Ok(Self {
                handle: handle as u32,
            }),
            error => Err(Error::Platform(error)),
        }
    }

    /// Local lifetime correlation, never peer-provided authorization.
    pub fn handle(&self) -> u32 {
        self.handle
    }

    /// Copy at most one available prefix. Zero means no stream progress; no
    /// peer wait or complete-record interpretation is hidden in this call.
    pub fn try_read(&mut self, output: &mut [u8]) -> Result<usize, Error> {
        if output.len() > 4096 {
            return Err(Error::Platform(-22));
        }
        let result = diagnostics::call(
            "vchan.read",
            format_args!("handle={handle}", handle = self.handle),
            None,
            None,
            || unsafe { sys_xen_vchan_read(self.handle, output.as_mut_ptr(), output.len()) },
        );
        if result >= 0 && result as usize <= output.len() {
            Ok(result as usize)
        } else {
            Err(Error::Platform(result))
        }
    }

    /// Copy at most one outgoing prefix. Retain the unsent suffix until a later
    /// call; successful progress does not establish peer processing or durability.
    pub fn try_write(&mut self, input: &[u8]) -> Result<usize, Error> {
        if input.len() > 4096 {
            return Err(Error::Platform(-22));
        }
        let result = diagnostics::call(
            "vchan.write",
            format_args!("handle={handle}", handle = self.handle),
            None,
            None,
            || unsafe { sys_xen_vchan_write(self.handle, input.as_ptr(), input.len()) },
        );
        if result >= 0 && result as usize <= input.len() {
            Ok(result as usize)
        } else {
            Err(Error::Platform(result))
        }
    }

    /// Observe whether the original server remains live. False does not release
    /// mappings; explicit close must still withdraw this connection's resources.
    pub fn connected(&mut self) -> Result<bool, Error> {
        match diagnostics::call(
            "vchan.status",
            format_args!("handle={handle}", handle = self.handle),
            None,
            None,
            || unsafe { sys_xen_vchan_status(self.handle) },
        ) {
            0 => Ok(false),
            1 => Ok(true),
            error => Err(Error::Platform(error)),
        }
    }

    /// Consume the owner and withdraw every mapping/event before permitting
    /// another stream. Errors retain quarantined addresses until domain teardown.
    pub fn close(self) -> Result<(), Error> {
        match diagnostics::call(
            "vchan.close",
            format_args!("handle={handle}", handle = self.handle),
            None,
            None,
            || unsafe { sys_xen_vchan_close(self.handle) },
        ) {
            0 => Ok(()),
            error => Err(Error::Platform(error)),
        }
    }
}
