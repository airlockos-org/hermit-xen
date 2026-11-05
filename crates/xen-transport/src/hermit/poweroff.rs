//! Cooperative handling of Xen's standard toolstack poweroff request. The sole
//! domain XenStore connection owns both the watch and transactional acknowledgement.

use super::{diagnostics, store::Watch};
use crate::Error;

unsafe extern "C" {
    fn sys_xen_poweroff_enable(deadline: u64) -> i32;
    fn sys_xen_poweroff_requested(deadline: u64) -> i32;
}

/// One subscription retained until domain teardown. A continuing application
/// must poll it fairly, stop new work on true and terminate the guest. This
/// grants no write interface or ability to shut down another domain.
pub struct Poweroff {
    /// Original fixed-node watch; events are hints, never shutdown authority.
    watch: Watch,
}

impl Poweroff {
    /// Subscribe before advertising poweroff support, using one bounded domain
    /// watch slot. The toolstack sends PV poweroff only after this advertisement.
    pub fn new(deadline: u64) -> Result<Self, Error> {
        let watch = Watch::new("control/shutdown", deadline)?;
        match diagnostics::call(
            "xenstore.poweroff_enable",
            format_args!("path=control/shutdown"),
            Some(deadline),
            None,
            || unsafe { sys_xen_poweroff_enable(deadline) },
        ) {
            0 => Ok(Self { watch }),
            error => Err(Error::Platform(error)),
        }
    }

    /// Transactionally consume a supported request after a watch hint. Unknown
    /// commands remain unacknowledged; errors require terminating, not recreating
    /// this subscription or replaying an uncertain acknowledgement.
    pub fn requested(&mut self, deadline: u64) -> Result<bool, Error> {
        if !self.watch.changed(deadline)? {
            return Ok(false);
        }

        match diagnostics::call(
            "xenstore.poweroff_request",
            format_args!("path=control/shutdown"),
            Some(deadline),
            None,
            || unsafe { sys_xen_poweroff_requested(deadline) },
        ) {
            0 => Ok(false),
            1 => Ok(true),
            error => Err(Error::Platform(error)),
        }
    }
}
