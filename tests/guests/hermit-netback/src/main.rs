//! Real netback fixture: bounded independent Linux clients and a separate trusted
//! IPC lifecycle controller. No IP forwarding or automatic admission is enabled.
use hermit as _;
use xen_transport::hermit::{
    endpoint,
    netback::{Netback, Status},
};
use xen_transport::{Error, Kind, Peer, Wire};

#[path = "../../net_control.rs"]
mod control;

unsafe extern "C" {
    fn sys_xen_netback_receive(handle: u32, buffer: *mut u8, capacity: usize) -> i32;
}

/// Distinguish active work from a charged failed lease; failures are never retried.
enum Phase {
    Opening,
    Ready,
    Failed,
}

/// One bounded application work slot; at most one pending reply per client.
struct Client {
    /// Exact opaque kernel owner authorized by the controller command.
    net: Netback,
    /// Domain recorded only for fixture evidence, never read from packet bytes.
    peer: u16,
    /// Control/data scheduling state, separate from the kernel's authoritative gate.
    phase: Phase,
    /// Copied reply retained while that client's receive ring applies backpressure.
    reply: Option<Vec<u8>>,
    /// Completed copied replies in this interface lifetime.
    packets: u32,
    /// Next absolute control observation; packet polling performs no XenStore I/O.
    next_control: u64,
}

/// Preserve raw platform errno in the correlated lab response.
fn code(error: Error) -> i32 {
    match error {
        Error::Platform(code) => code,
        _ => -5,
    }
}

/// Drive at most one control/data record per client per turn. A stalled client
/// has one charged slot and one pending reply; it cannot monopolize a work loop.
fn main() {
    let mut pending = endpoint::Pending::new(Peer { domain: 0 }, endpoint::now_ns())
        .expect("authorized controller endpoint");
    let offer = pending.offer();
    println!(
        "XEN_IPC_OFFER port={port} grant={grant} session={session}",
        port = offer.port,
        grant = offer.grant,
        session = offer.session
    );
    let mut channel = loop {
        let observed = endpoint::generation();
        if let Some(channel) = pending.accept().expect("controller handshake") {
            break channel;
        }
        let _ = endpoint::wait(observed, endpoint::now_ns().saturating_add(10_000_000_000));
    };
    let mut clients: [Option<Client>; 4] = [const { None }; 4];
    let mut total = 0u32;
    let mut faults = 0u32;
    let mut stopping = false;
    while !stopping {
        let observed = endpoint::generation();
        match channel.try_recv() {
            Ok(message) => {
                assert_eq!(message.kind, Kind::Request);
                let request =
                    control::Request::decode(message.payload()).expect("trusted lab command");
                let result = match request {
                    control::Request::Attach(peer) => match Netback::open(peer) {
                        Ok(net) => {
                            let handle = net.handle().expect("new owner");
                            let target = clients
                                .iter_mut()
                                .find(|slot| slot.is_none())
                                .expect("kernel/application capacity correspondence");
                            *target = Some(Client {
                                net,
                                peer,
                                phase: Phase::Opening,
                                reply: None,
                                packets: 0,
                                next_control: 0,
                            });
                            println!("NETBACK_ATTACHED peer={peer} handle={handle}");
                            handle as i32
                        }
                        Err(error) => code(error),
                    },
                    control::Request::Detach(handle) => {
                        if let Some(slot) = clients.iter_mut().find(|slot| {
                            slot.as_ref()
                                .is_some_and(|client| client.net.handle() == Some(handle))
                        }) {
                            let client = slot.take().expect("matching owner");
                            client.net.close().map_or_else(code, |()| 0)
                        } else {
                            -22
                        }
                    }
                    control::Request::ProbeStale(handle) => {
                        let mut bytes = [0; 4096];
                        let result = unsafe {
                            sys_xen_netback_receive(handle, bytes.as_mut_ptr(), bytes.len())
                        };
                        assert_eq!(result, -22, "retired handle touched a new owner");
                        println!("NETBACK_STALE_HANDLE_REJECTED handle={handle}");
                        result
                    }
                    control::Request::Stop => {
                        assert!(
                            clients
                                .iter()
                                .flatten()
                                .all(|client| matches!(client.phase, Phase::Failed)),
                            "usable leases must be retired before stopping"
                        );
                        stopping = true;
                        0
                    }
                };
                channel
                    .send_typed(
                        message.id,
                        &control::Response { result },
                        channel.deadline_after(1_000_000_000),
                    )
                    .expect("correlated controller result");
            }
            Err(Error::Empty) => {}
            Err(error) => panic!("controller channel: {error:?}"),
        }
        for slot in &mut clients {
            let Some(client) = slot.as_mut() else {
                continue;
            };
            if matches!(client.phase, Phase::Failed) {
                continue;
            }
            let now = endpoint::now_ns();
            if now >= client.next_control {
                match client.net.progress() {
                    Ok(Status::Closed) => {
                        *slot = None;
                        continue;
                    }
                    Ok(Status::Pending) => {
                        client.next_control = now.saturating_add(1_000_000);
                        continue;
                    }
                    Ok(Status::Ready) => {
                        client.phase = Phase::Ready;
                        client.next_control = now.saturating_add(50_000_000);
                    }
                    Err(error) => {
                        client.phase = Phase::Failed;
                        faults += 1;
                        println!(
                            "NETBACK_CLIENT_FAULT peer={peer} handle={handle} error={error:?}",
                            peer = client.peer,
                            handle = client.net.handle().unwrap_or(0)
                        );
                        continue;
                    }
                }
            }
            if !matches!(client.phase, Phase::Ready) {
                continue;
            }
            let result = (|| {
                if let Some(reply) = client.reply.as_ref() {
                    if client.net.try_send(reply)? {
                        client.reply = None;
                        client.packets += 1;
                        total += 1;
                        if client.packets == 600 {
                            println!(
                                "NETBACK_CLIENT_PASS peer={peer} handle={handle} packets=600",
                                peer = client.peer,
                                handle = client.net.handle().unwrap_or(0)
                            );
                        }
                    }
                } else {
                    let mut bytes = [0; 4096];
                    if let Some(length) = client.net.receive(&mut bytes)? {
                        // Linux also emits ordinary IPv6/link traffic when
                        // its interface comes up. Consume one such frame within
                        // this turn, but echo/count only our isolated test type.
                        if length < 14 || bytes[12..14] != [0x88, 0xb5] {
                            return Ok(());
                        }
                        assert!((19..=1500).contains(&length));
                        assert_eq!(bytes[18], 0);
                        let destination: [u8; 6] = bytes[..6].try_into().expect("fixed MAC");
                        let source: [u8; 6] = bytes[6..12].try_into().expect("fixed MAC");
                        bytes[..6].copy_from_slice(&source);
                        bytes[6..12].copy_from_slice(&destination);
                        bytes[18] = 1;
                        client.reply = Some(bytes[..length].to_vec());
                    }
                }
                Ok::<(), Error>(())
            })();
            if let Err(error) = result {
                client.phase = Phase::Failed;
                faults += 1;
                println!(
                    "NETBACK_CLIENT_FAULT peer={peer} handle={handle} error={error:?}",
                    peer = client.peer,
                    handle = client.net.handle().unwrap_or(0)
                );
            }
        }
        if !stopping {
            let _ = endpoint::wait(observed, endpoint::now_ns().saturating_add(1_000_000));
        }
    }
    let deadline = endpoint::now_ns().saturating_add(2_000_000_000);
    loop {
        match channel.close(deadline) {
            Ok(()) => break,
            Err(Error::Platform(-16)) if endpoint::now_ns() < deadline => {
                let _ = endpoint::wait(
                    endpoint::generation(),
                    endpoint::now_ns().saturating_add(1_000_000),
                );
            }
            Err(error) => panic!("controller teardown: {error:?}"),
        }
    }
    println!("XEN_IPC_RELEASED grants=0 maps=0");
    assert_eq!(total, 1800);
    assert_eq!(faults, 1);
    println!("HERMIT_NETBACK_PASS packets={total} quarantined={faults}");
    println!("SERVICE_PASS");
}
