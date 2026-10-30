//! Raw standard netif backend leases for explicitly selected Linux clients.
//! The trusted Xen lifecycle controller must retire a lease before allowing its
//! domain ID to be recreated or reused; a raw ID is not a VM incarnation.
//! Packet calls are nonblocking and process at most one descriptor. No IP stack,
//! routing, policy discovery or automatic client admission is supplied here.

use crate::Error;

unsafe extern "C" {
    fn sys_xen_netback_open(peer: u16) -> i32;
    fn sys_xen_netback_progress(handle: u32) -> i32;
    fn sys_xen_netback_receive(handle: u32, buffer: *mut u8, capacity: usize) -> i32;
    fn sys_xen_netback_send(handle: u32, buffer: *const u8, bytes: usize) -> i32;
    fn sys_xen_netback_close(handle: u32) -> i32;
}

/// Observable result of one bounded XenBus control step.
#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    /// The frontend has not yet published complete connection parameters.
    Pending,
    /// The interface is connected and admits packet calls.
    Ready,
    /// The peer requested closure and all resources were explicitly released.
    Closed,
}

/// One controller-authorized interface lifetime. Handles never repeat within
/// the kernel owner; failed or dropped leases retain charged kernel resources.
#[must_use = "retire the lease before permitting domain-ID reuse"]
pub struct Netback {
    /// Present until confirmed peer closure or consuming explicit close.
    handle: Option<u32>,
}

impl Netback {
    /// Reserve the selected domain's toolstack-provisioned vif/0 without waiting
    /// for its frontend. Only four active/retiring/quarantined clients fit.
    pub fn open(peer: u16) -> Result<Self, Error> {
        let handle = unsafe { sys_xen_netback_open(peer) };
        if handle <= 0 {
            return Err(Error::Platform(handle));
        }
        Ok(Self {
            handle: Some(handle as u32),
        })
    }

    /// Local lifetime label for trusted controller correlation. A wire claim
    /// cannot construct this owner; old labels cannot access a reused slot.
    pub fn handle(&self) -> Option<u32> {
        self.handle
    }

    /// Perform one bounded control step. Call separately from packet scheduling;
    /// no peer-state wait loop runs, and one pending client need not stall others.
    pub fn progress(&mut self) -> Result<Status, Error> {
        let Some(handle) = self.handle else {
            return Ok(Status::Closed);
        };
        match unsafe { sys_xen_netback_progress(handle) } {
            0 => Ok(Status::Pending),
            1 => {
                self.handle = None;
                Ok(Status::Closed)
            }
            2 => Ok(Status::Ready),
            error => Err(Error::Platform(error)),
        }
    }

    /// Copy at most one incoming frame into private application memory. None
    /// means no packet or the interface is still waiting for its frontend.
    pub fn receive(&mut self, bytes: &mut [u8; 4096]) -> Result<Option<usize>, Error> {
        let handle = self.handle.ok_or(Error::Closed)?;
        match unsafe { sys_xen_netback_receive(handle, bytes.as_mut_ptr(), bytes.len()) } {
            0 | -11 => Ok(None),
            length if (1..=4096).contains(&length) => Ok(Some(length as usize)),
            error => Err(Error::Platform(error)),
        }
    }

    /// Try one copied outgoing packet; false is temporary receive-buffer or
    /// connection backpressure. True reports copy completion, not delivery.
    pub fn try_send(&mut self, bytes: &[u8]) -> Result<bool, Error> {
        let handle = self.handle.ok_or(Error::Closed)?;
        match unsafe { sys_xen_netback_send(handle, bytes.as_ptr(), bytes.len()) } {
            0 | -11 => Ok(false),
            1 => Ok(true),
            error => Err(Error::Platform(error)),
        }
    }

    /// Stop packet admission, withdraw ring mappings/events and retire this
    /// lifetime before the controller permits destruction/recreation or ID reuse.
    /// Errors consume this application handle and retain quarantined resources;
    /// Drop performs no hidden cleanup or replay of ambiguous effects.
    pub fn close(self) -> Result<(), Error> {
        let Some(handle) = self.handle else {
            return Ok(());
        };
        match unsafe { sys_xen_netback_close(handle) } {
            0 => Ok(()),
            error => Err(Error::Platform(error)),
        }
    }
}
