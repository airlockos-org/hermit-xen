//! Explicit lab-only retained mappings for hostile-backend acceptance. These
//! helpers are excluded unless the caller enables the `lab` feature. They reuse
//! the IPC adapter's native grant mapping rather than duplicate gntdev ioctls.

use super::grant::GrantPage;
use crate::Peer;
use std::{io, mem::ManuallyDrop};

/// One deliberately retained foreign grant, with no exposed data pointer. It
/// stays charged to this process until explicit release or process termination;
/// a failed release is not automatically replayed by a destructor.
#[must_use = "release the held mapping explicitly"]
pub struct RetainedGrant {
    /// Native adapter ownership, held through ambiguous cleanup until process exit.
    page: ManuallyDrop<GrantPage>,
}

impl RetainedGrant {
    /// Retain the exact authorized fixture peer/grant. Xen still enforces the
    /// grant's recipient permissions; this creates no mapping to ungranted memory.
    pub fn map(peer: Peer, grant: u32) -> io::Result<Self> {
        Ok(Self {
            page: ManuallyDrop::new(GrantPage::map(peer.domain, grant)?),
        })
    }

    /// Withdraw the mapping once, preserving the error and retained OS resources
    /// if cleanup fails. The owning lab process must then terminate for recovery.
    pub fn release(mut self) -> io::Result<()> {
        self.page.close()?;
        unsafe {
            ManuallyDrop::drop(&mut self.page);
        }
        Ok(())
    }
}
