//! Exercise real raw disk I/O without a filesystem or unbounded buffers.
#[cfg(target_os = "hermit")]
use hermit as _;

fn main() {
    #[cfg(target_os = "hermit")]
    run();
}

#[cfg(target_os = "hermit")]
fn run() {
    use xen_transport::hermit::block::Device;
    if std::env::args().any(|arg| arg == "--no-device") {
        assert!(Device::open().is_err());
        println!("HERMIT_BLOCK_NO_DEVICE_PASS");
        println!("HERMIT_BLOCK_PASS");
        return;
    }
    let mut disk = Device::open().expect("connect Xen VBD");
    // IPC and block I/O must retain the same grant frame without remapping it.
    let mut pending =
        xen_transport::hermit::endpoint::Pending::new(xen_transport::Peer { domain: 0 }, 42)
            .expect("independent IPC endpoint alongside block grants");
    let sectors = disk.sectors();
    assert!(sectors >= 16);
    let mut bytes = [0; 4096];
    if std::env::args().any(|arg| arg == "--read-only") {
        disk.read(0, &mut bytes).expect("read-only read");
        assert!(matches!(
            disk.write(0, &bytes),
            Err(xen_transport::Error::Platform(-30))
        ));
        disk.read(sectors - 8, &mut bytes)
            .expect("read after denied write");
        pending.close().expect("release IPC endpoint");
        disk.close().expect("read-only disconnect");
        println!("HERMIT_BLOCK_IO_PASS read_only=true");
        println!("HERMIT_BLOCK_PASS");
        return;
    }

    assert!(disk.read(sectors, &mut bytes[..512]).is_err());
    assert!(disk.write(sectors - 1, &bytes).is_err());
    assert!(disk.write(0, &bytes[..511]).is_err());
    for iteration in 0..80_u64 {
        // More than two complete ring wraps, including the final disk page.
        let sector = if iteration % 2 == 0 { 0 } else { sectors - 8 };
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = (index as u64 ^ iteration) as u8;
        }
        disk.write(sector, &bytes).expect("block write");
        bytes.fill(0);
        disk.read(sector, &mut bytes).expect("block read");
        assert!(
            bytes
                .iter()
                .enumerate()
                .all(|(index, byte)| *byte == (index as u64 ^ iteration) as u8)
        );
    }
    pending.close().expect("release unused IPC endpoint");
    disk.read(0, &mut bytes)
        .expect("block grants survive IPC teardown");
    disk.flush().expect("stable backend flush");
    println!("HERMIT_BLOCK_IO_PASS sectors={sectors} iterations=80");
    disk.close()
        .expect("XenBus disconnect and grant revocation");
    assert!(disk.read(0, &mut bytes).is_err());
    println!("HERMIT_BLOCK_PASS");
}
