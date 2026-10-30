//! Deliberately malformed native frontend, built only with fixture kernel hooks.
use hermit as _;
use xen_transport::hermit::netfront::Netfront;

unsafe extern "C" {
    fn sys_xen_netfront_fault(mode: u32) -> i32;
}

/// Send one malformed record and leave its mappings active while the independent
/// healthy Linux clients proceed; no completion or teardown is falsely claimed.
fn main() {
    let mut args = std::env::args().skip(1);
    let peer: u16 = args
        .next()
        .expect("backend domain")
        .parse()
        .expect("domain");
    let mode: u32 = args.next().expect("fault mode").parse().expect("mode");
    let mut net = Netfront::open(peer).expect("native hostile fixture connection");
    assert_eq!(unsafe { sys_xen_netfront_fault(mode) }, 0);
    let packet = [0x55; 64];
    assert!(
        net.try_send(&packet)
            .expect("publish one hostile descriptor")
    );
    std::thread::sleep(std::time::Duration::from_secs(1));
    println!("HERMIT_NET_HOSTILE_SENT mode={mode}");
}
