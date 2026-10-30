//! Raw standard Xen netif access. The kernel owns descriptors, grants and copied
//! packet pages; application buffers are never shared with the network provider.
//! Calls admit an explicitly selected peer and perform bounded nonblocking work.
//! Dropping this handle retains charged kernel resources. Close is explicit and
//! consuming because a failed cleanup must not be automatically replayed.

use crate::Error;

unsafe extern "C" {
    fn sys_xen_netfront_open(peer: u16) -> i32;
    fn sys_xen_netfront_send(buffer: *const u8, bytes: usize) -> i32;
    fn sys_xen_netfront_poll(buffer: *mut u8, capacity: usize) -> i32;
    fn sys_xen_netfront_close() -> i32;
}

/// Exclusive handle to the toolstack-provisioned vif/0. This is an Ethernet
/// interface, without IP forwarding, sockets or firewall policy.
#[must_use = "close the interface explicitly before discarding its owner"]
pub struct Netfront {
    /// Prevent callers from constructing another owner without successful open.
    _private: (),
}

impl Netfront {
    /// Attach only to the exact caller-selected backend domain.
    pub fn open(peer: u16) -> Result<Self, Error> {
        checked(unsafe { sys_xen_netfront_open(peer) })?;
        Ok(Self { _private: () })
    }

    /// Copy and enqueue one packet. False is temporary backpressure; true is
    /// local acceptance, not a guarantee of backend or network delivery.
    pub fn try_send(&mut self, bytes: &[u8]) -> Result<bool, Error> {
        match unsafe { sys_xen_netfront_send(bytes.as_ptr(), bytes.len()) } {
            0 => Ok(true),
            -11 => Ok(false),
            error => Err(Error::Platform(error)),
        }
    }

    /// Make bounded progress and copy at most one frame after grant revocation.
    /// None means no packet; callers must also wake periodically to service TX
    /// and revocation deadlines if no event arrives from a stalled backend.
    pub fn poll(&mut self, bytes: &mut [u8; 4096]) -> Result<Option<usize>, Error> {
        match unsafe { sys_xen_netfront_poll(bytes.as_mut_ptr(), bytes.len()) } {
            0 => Ok(None),
            length if (1..=4096).contains(&length) => Ok(Some(length as usize)),
            error => Err(Error::Platform(error)),
        }
    }

    /// Complete bounded XenBus shutdown and withdraw the kernel-owned grants.
    /// Failure retains quarantined resources and consumes this application
    /// handle; it cannot be retried with an uncertain old event-channel identity.
    pub fn close(self) -> Result<(), Error> {
        checked(unsafe { sys_xen_netfront_close() })
    }
}

/// Preserve kernel errors without treating an ambiguous effect as success.
fn checked(result: i32) -> Result<(), Error> {
    match result {
        0 => Ok(()),
        -110 => Err(Error::Timeout),
        error => Err(Error::Platform(error)),
    }
}
