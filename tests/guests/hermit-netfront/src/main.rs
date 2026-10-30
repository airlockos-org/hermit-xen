//! Exchange Ethernet frames with Linux netback without IP or a forwarding path.
#[cfg(target_os = "hermit")]
use hermit as _;

#[path = "../../net_frames.rs"]
mod frames;

/// Run only on Hermit; ordinary host compilation checks the fixture's syntax.
fn main() {
    #[cfg(target_os = "hermit")]
    run();
}

/// Exercise real grants/rings, idle wakeups, and explicit connection teardown.
#[cfg(target_os = "hermit")]
fn run() {
    use std::time::{Duration, Instant};
    use xen_transport::hermit::netfront::Netfront;
    let mut net = Netfront::open(0).expect("connect explicitly selected Linux netback");
    let mut buffer = [0; 4096];
    for sequence in 0..frames::PACKETS {
        let request = frames::frame(sequence, false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !net.try_send(&request).expect("enqueue frame") {
            assert!(Instant::now() < deadline, "TX deadline");
            assert!(net.poll(&mut buffer).expect("TX progress").is_none());
            std::thread::sleep(Duration::from_millis(1));
        }
        loop {
            if let Some(length) = net.poll(&mut buffer).expect("poll copied Ethernet packet") {
                assert_eq!(&buffer[..length], frames::frame(sequence, true));
                break;
            }
            assert!(Instant::now() < deadline, "RX deadline");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    net.close().expect("close XenBus and revoke grants");
    println!(
        "HERMIT_NETFRONT_EXCHANGE_PASS packets={packets}",
        packets = frames::PACKETS
    );
    println!("HERMIT_NETFRONT_PASS");
}
