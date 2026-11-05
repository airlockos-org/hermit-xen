//! Raw standard Xen netif access. The kernel owns descriptors, grants and copied
//! packet pages; application buffers are never shared with the network provider.
//! Calls admit an explicitly selected peer and perform bounded nonblocking work.
//! Dropping this handle retains charged kernel resources. Close is explicit and
//! consuming because a failed cleanup must not be automatically replayed.

use super::diagnostics;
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
    /// Original explicitly selected backend, retained only for diagnostics.
    peer: u16,
}

impl Netfront {
    /// Attach only to the exact caller-selected backend domain.
    pub fn open(peer: u16) -> Result<Self, Error> {
        checked(diagnostics::call(
            "netfront.open",
            format_args!("peer={peer}"),
            None,
            None,
            || unsafe { sys_xen_netfront_open(peer) },
        ))?;
        log::debug!("operation=netfront.open state=attached peer={peer}");
        Ok(Self { peer })
    }

    /// Copy and enqueue one packet. False is temporary backpressure; true is
    /// local acceptance, not a guarantee of backend or network delivery.
    pub fn try_send(&mut self, bytes: &[u8]) -> Result<bool, Error> {
        match diagnostics::call(
            "netfront.send",
            format_args!(
                "peer={peer} bytes={length}",
                peer = self.peer,
                length = bytes.len()
            ),
            None,
            Some(-11),
            || unsafe { sys_xen_netfront_send(bytes.as_ptr(), bytes.len()) },
        ) {
            0 => {
                log::trace!(
                    "operation=netfront.send peer={peer} bytes={length}",
                    peer = self.peer,
                    length = bytes.len()
                );
                Ok(true)
            }
            -11 => Ok(false),
            error => Err(Error::Platform(error)),
        }
    }

    /// Make bounded progress and copy at most one frame after grant revocation.
    /// None means no packet; callers must also wake periodically to service TX
    /// and revocation deadlines if no event arrives from a stalled backend.
    pub fn poll(&mut self, bytes: &mut [u8; 4096]) -> Result<Option<usize>, Error> {
        match diagnostics::call(
            "netfront.poll",
            format_args!("peer={peer}", peer = self.peer),
            None,
            None,
            || unsafe { sys_xen_netfront_poll(bytes.as_mut_ptr(), bytes.len()) },
        ) {
            0 => Ok(None),
            length if (1..=4096).contains(&length) => {
                log::trace!(
                    "operation=netfront.receive peer={peer} bytes={length}",
                    peer = self.peer
                );
                Ok(Some(length as usize))
            }
            error => Err(Error::Platform(error)),
        }
    }

    /// Complete bounded XenBus shutdown and withdraw the kernel-owned grants.
    /// Failure retains quarantined resources and consumes this application
    /// handle; it cannot be retried with an uncertain old event-channel identity.
    pub fn close(self) -> Result<(), Error> {
        let result = checked(diagnostics::call(
            "netfront.close",
            format_args!("peer={peer}", peer = self.peer),
            None,
            None,
            || unsafe { sys_xen_netfront_close() },
        ));
        log::debug!(
            "operation=netfront.close peer={peer} result={result:?}",
            peer = self.peer
        );
        result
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
