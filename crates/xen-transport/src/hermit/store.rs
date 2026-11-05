//! Read/watch views of the VM's existing XenStore permission scope. This
//! exposes no writes, new daemon or alternative control authority. Native
//! directory replies retain their NUL separators; values remain owned bytes.

use super::diagnostics;
use crate::Error;

unsafe extern "C" {
    fn sys_xen_store_read(
        name: *const u8,
        length: usize,
        directory: u8,
        output: *mut u8,
        capacity: usize,
        deadline: u64,
    ) -> i32;
    fn sys_xen_store_watch(name: *const u8, length: usize, deadline: u64) -> i64;
    fn sys_xen_store_changed(identity: u32, deadline: u64) -> i32;
    fn sys_xen_store_unwatch(identity: u32, deadline: u64) -> i32;
}

/// Copy the exact native reply, with no truncation to the first directory name.
fn read(path: &str, directory: u8, output: &mut [u8; 4096], deadline: u64) -> Result<usize, Error> {
    let operation = if directory == 0 {
        "xenstore.read"
    } else {
        "xenstore.directory"
    };
    let result = diagnostics::call(
        operation,
        format_args!("path={path:?}"),
        Some(deadline),
        Some(-2),
        || unsafe {
            sys_xen_store_read(
                path.as_ptr(),
                path.len(),
                directory,
                output.as_mut_ptr(),
                output.len(),
                deadline,
            )
        },
    );
    match result {
        count if (0..=4096).contains(&count) => Ok(count as usize),
        error => Err(Error::Platform(error)),
    }
}

/// Read one VM-permitted XenStore value into private memory by an absolute deadline.
pub fn value(path: &str, output: &mut [u8; 4096], deadline: u64) -> Result<usize, Error> {
    read(path, 0, output, deadline)
}

/// Read all native NUL-separated child names, bounded by XenStore's wire limit.
pub fn directory(path: &str, output: &mut [u8; 4096], deadline: u64) -> Result<usize, Error> {
    read(path, 1, output, deadline)
}

/// One actual subscription to its original node. Dropping it retains its
/// bounded kernel registration; close is explicit and consuming.
#[must_use = "close watches explicitly; dropping retains the mailbox charge"]
pub struct Watch {
    /// Nonreused identity issued by this domain's existing watch mailbox.
    identity: u32,
}

impl Watch {
    /// Register an original path within the VM's existing XenStore permissions.
    pub fn new(path: &str, deadline: u64) -> Result<Self, Error> {
        let result = diagnostics::call(
            "xenstore.watch",
            format_args!("path={path:?}"),
            Some(deadline),
            None,
            || unsafe { sys_xen_store_watch(path.as_ptr(), path.len(), deadline) },
        );
        if (1..=i64::from(u32::MAX)).contains(&result) {
            log::debug!("operation=xenstore.watch state=registered path={path:?} watch={result}");
            Ok(Self {
                identity: result as u32,
            })
        } else {
            Err(Error::Platform(result as i32))
        }
    }

    /// Consume a coalesced hint. Re-read authoritative nodes after a true result;
    /// an event's path is not a substitute for that observation.
    pub fn changed(&mut self, deadline: u64) -> Result<bool, Error> {
        match diagnostics::call(
            "xenstore.watch_poll",
            format_args!("watch={watch}", watch = self.identity),
            Some(deadline),
            None,
            || unsafe { sys_xen_store_changed(self.identity, deadline) },
        ) {
            0 => Ok(false),
            1 => Ok(true),
            error => Err(Error::Platform(error)),
        }
    }

    /// Explicitly withdraw the original subscription. An error consumes the
    /// handle and retains the uncertain registration; no automatic replay occurs.
    pub fn close(self, deadline: u64) -> Result<(), Error> {
        match diagnostics::call(
            "xenstore.unwatch",
            format_args!("watch={watch}", watch = self.identity),
            Some(deadline),
            None,
            || unsafe { sys_xen_store_unwatch(self.identity, deadline) },
        ) {
            0 => Ok(()),
            error => Err(Error::Platform(error)),
        }
    }
}
