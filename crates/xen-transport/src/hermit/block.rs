//! Bounded raw Xen block I/O, independent of the IPC channel lifecycle.
//! One device and one outstanding request per guest; each request uses at most
//! one 4096-byte kernel bounce page. Callers own allocation and storage policy.

use crate::Error;

unsafe extern "C" {
    fn sys_xen_block_open() -> i32;
    fn sys_xen_block_sectors() -> u64;
    fn sys_xen_block_io(operation: u32, sector: u64, buffer: *mut u8, bytes: usize) -> i32;
    fn sys_xen_block_close() -> i32;
}

fn checked(result: i32) -> Result<(), Error> {
    match result {
        0 => Ok(()),
        -110 => Err(Error::Timeout),
        other => Err(Error::Platform(other)),
    }
}

/// Exclusive capability to the sole toolstack-attached block device.
/// Dropping attempts a bounded close; failed revocation retains kernel pages.
pub struct Device {
    /// Capacity in 512-byte sectors, checked during XenBus connection.
    sectors: u64,
    /// Whether explicit close has successfully released the backend grants.
    closed: bool,
}

impl Device {
    /// Connect to exactly one XenStore VBD; additional devices are rejected.
    pub fn open() -> Result<Self, Error> {
        checked(unsafe { sys_xen_block_open() })?;
        let sectors = unsafe { sys_xen_block_sectors() };
        if sectors == 0 {
            let _ = unsafe { sys_xen_block_close() };
            return Err(Error::Malformed);
        }
        Ok(Self {
            sectors,
            closed: false,
        })
    }

    /// Return the immutable connected capacity in sectors.
    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    /// Read one to eight complete sectors, copying into private caller memory.
    pub fn read(&mut self, sector: u64, buffer: &mut [u8]) -> Result<(), Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        checked(unsafe { sys_xen_block_io(0, sector, buffer.as_mut_ptr(), buffer.len()) })
    }

    /// Write one to eight complete sectors, without granting the caller's buffer.
    pub fn write(&mut self, sector: u64, buffer: &[u8]) -> Result<(), Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        checked(unsafe { sys_xen_block_io(1, sector, buffer.as_ptr().cast_mut(), buffer.len()) })
    }

    /// Require a backend cache flush; unsupported flushing is an explicit error.
    pub fn flush(&mut self) -> Result<(), Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        checked(unsafe { sys_xen_block_io(3, 0, core::ptr::null_mut(), 0) })
    }

    /// Complete XenBus closure and grant revocation, retaining errors for retry.
    pub fn close(&mut self) -> Result<(), Error> {
        if !self.closed {
            checked(unsafe { sys_xen_block_close() })?;
            self.closed = true;
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
