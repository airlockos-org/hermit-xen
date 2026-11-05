//! Raw standard netif backend leases for explicitly selected Linux clients.
//! The trusted Xen lifecycle controller must retire a lease before allowing its
//! domain ID to be recreated or reused; a raw ID is not a VM incarnation.
//! Packet calls are nonblocking and process at most one descriptor. No IP stack,
//! routing, policy discovery or automatic client admission is supplied here.

use super::diagnostics;
use crate::Error;

unsafe extern "C" {
    fn sys_xen_netback_open(peer: u16) -> i32;
    fn sys_xen_netback_open_driver(peer: u16) -> i32;
    fn sys_xen_netback_progress(handle: u32) -> i32;
    fn sys_xen_netback_receive(handle: u32, buffer: *mut u8, capacity: usize) -> i32;
    fn sys_xen_netback_send(handle: u32, buffer: *const u8, bytes: usize) -> i32;
    fn sys_xen_netback_close(handle: u32) -> i32;
    fn sys_xen_netback_assignment(handle: u32, output: *mut u8, capacity: usize) -> i32;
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
    /// Explicit toolstack peer selected when this owner was created.
    peer: u16,
}

impl Netback {
    /// Reserve the selected domain's toolstack-provisioned vif/0 without waiting
    /// for its frontend. Only four active/retiring/quarantined clients fit.
    pub fn open(peer: u16) -> Result<Self, Error> {
        Self::opened(
            peer,
            diagnostics::call(
                "netback.open",
                format_args!("peer={peer}"),
                None,
                None,
                || unsafe { sys_xen_netback_open(peer) },
            ),
        )
    }

    /// Attach as a native driver domain. Closing removes this exact owned
    /// backend record after resource release, satisfying libxl's normal driver
    /// cleanup wait without a Linux hotplug daemon or general command service.
    pub fn attach(peer: u16) -> Result<Self, Error> {
        Self::opened(
            peer,
            diagnostics::call(
                "netback.attach",
                format_args!("peer={peer}"),
                None,
                None,
                || unsafe { sys_xen_netback_open_driver(peer) },
            ),
        )
    }

    /// Retain only a positively created native owner from these two constructors.
    fn opened(peer: u16, handle: i32) -> Result<Self, Error> {
        if handle <= 0 {
            return Err(Error::Platform(handle));
        }
        log::debug!("operation=netback.open state=reserved peer={peer} handle={handle}");
        Ok(Self {
            handle: Some(handle as u32),
            peer,
        })
    }

    /// Local lifetime label for trusted controller correlation. A wire claim
    /// cannot construct this owner; old labels cannot access a reused slot.
    pub fn handle(&self) -> Option<u32> {
        self.handle
    }

    /// Read assigned-address text from this connected owner's original node.
    /// The kernel checks the retained lease marker and current online/link state
    /// in one transaction. A result is a temporary observation; applications
    /// must also require current policy and use this same live interface.
    pub fn assignment<'a>(
        &'a mut self,
        output: &'a mut [u8; 128],
    ) -> Result<Assignment<'a>, Error> {
        let handle = self.handle.ok_or(Error::Closed)?;
        match diagnostics::call(
            "netback.assignment",
            format_args!("peer={peer} handle={handle}", peer = self.peer),
            None,
            None,
            || unsafe { sys_xen_netback_assignment(handle, output.as_mut_ptr(), output.len()) },
        ) {
            count if (1..128).contains(&count) => Ok(Assignment {
                owner: self,
                text: &output[..count as usize],
            }),
            error => Err(Error::Platform(error)),
        }
    }

    /// Original selected peer observation. This label cannot construct or
    /// replace its owner; use the actual handle and current lifecycle too.
    pub fn peer(&self) -> u16 {
        self.peer
    }

    /// Perform one bounded control step. Call separately from packet scheduling;
    /// no peer-state wait loop runs, and one pending client need not stall others.
    pub fn progress(&mut self) -> Result<Status, Error> {
        let Some(handle) = self.handle else {
            return Ok(Status::Closed);
        };
        match diagnostics::call(
            "netback.progress",
            format_args!("peer={peer} handle={handle}", peer = self.peer),
            None,
            None,
            || unsafe { sys_xen_netback_progress(handle) },
        ) {
            0 => Ok(Status::Pending),
            1 => {
                self.handle = None;
                log::debug!(
                    "operation=netback.progress state=closed peer={peer} handle={handle}",
                    peer = self.peer
                );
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
        match diagnostics::call(
            "netback.receive",
            format_args!("peer={peer} handle={handle}", peer = self.peer),
            None,
            Some(-11),
            || unsafe { sys_xen_netback_receive(handle, bytes.as_mut_ptr(), bytes.len()) },
        ) {
            0 | -11 => Ok(None),
            length if (1..=4096).contains(&length) => {
                log::trace!(
                    "operation=netback.receive peer={peer} handle={handle} bytes={length}",
                    peer = self.peer
                );
                Ok(Some(length as usize))
            }
            error => Err(Error::Platform(error)),
        }
    }

    /// Try one copied outgoing packet; false is temporary receive-buffer or
    /// connection backpressure. True reports copy completion, not delivery.
    pub fn try_send(&mut self, bytes: &[u8]) -> Result<bool, Error> {
        let handle = self.handle.ok_or(Error::Closed)?;
        match diagnostics::call(
            "netback.send",
            format_args!("peer={peer} handle={handle}", peer = self.peer),
            None,
            Some(-11),
            || unsafe { sys_xen_netback_send(handle, bytes.as_ptr(), bytes.len()) },
        ) {
            0 | -11 => Ok(false),
            1 => {
                log::trace!(
                    "operation=netback.send peer={peer} handle={handle} bytes={length}",
                    peer = self.peer,
                    length = bytes.len()
                );
                Ok(true)
            }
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
        match diagnostics::call(
            "netback.close",
            format_args!("peer={peer} handle={handle}", peer = self.peer),
            None,
            None,
            || unsafe { sys_xen_netback_close(handle) },
        ) {
            0 => Ok(()),
            error => Err(Error::Platform(error)),
        }
    }
}

/// A snapshot associated with an exclusively borrowed, actually connected
/// interface. This cannot be constructed from a domain-ID or packet claim.
pub struct Assignment<'a> {
    /// Borrow prevents retirement or replacement while examining the snapshot.
    owner: &'a Netback,
    /// Exact privately copied native IP text, not yet parsed by an application.
    text: &'a [u8],
}

impl Assignment<'_> {
    /// Original trusted peer, distinct from addresses carried in packet data.
    pub fn peer(&self) -> u16 {
        self.owner.peer
    }

    /// Nonreused local owner label; it has no authority without its live owner.
    pub fn lease(&self) -> Option<u32> {
        self.owner.handle
    }

    /// Borrow native assigned-address bytes without trimming or reinterpretation.
    pub fn addresses(&self) -> &[u8] {
        self.text
    }
}
