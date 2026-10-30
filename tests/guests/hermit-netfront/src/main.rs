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
    if std::env::args().any(|arg| arg == "--retain-grant") {
        let mut net = Netfront::open(0).expect("connect retained-grant fixture");
        assert!(
            net.try_send(&frames::frame(0, false))
                .expect("publish offered page")
        );
        std::thread::sleep(Duration::from_millis(500));
        let mut buffer = [0; 4096];
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match net.poll(&mut buffer) {
                Err(xen_transport::Error::Platform(-110)) => break,
                Err(error) => {
                    panic!("unexpected failure before retained-grant deadline: {error:?}")
                }
                Ok(_) => {
                    assert!(
                        Instant::now() < deadline,
                        "busy grant was never quarantined"
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        assert_eq!(
            net.try_send(&frames::frame(1, false)),
            Err(xen_transport::Error::Platform(-5))
        );
        assert!(matches!(
            Netfront::open(0),
            Err(xen_transport::Error::Platform(-16))
        ));
        println!("HERMIT_NETFRONT_RETAINED_PASS");
        println!("HERMIT_NETFRONT_PASS");
        return;
    }
    for _ in 0..2 {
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
        net.close()
            .expect("close XenBus and revoke grants before reuse");
    }
    println!("HERMIT_NETFRONT_EXCHANGE_PASS packets=600 rounds=2");
    println!("HERMIT_NETFRONT_PASS");
}
