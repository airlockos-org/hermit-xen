//! Trusted dom0 lifecycle controller bridge for the netback lab. It reuses the
//! existing IPC transport, keeping network clients outside the control channel.
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;
use xen_transport::{Channel, Offer, Peer, Wire, linux::Linux};

#[path = "../../net_control.rs"]
mod control;

/// Local root-only test socket; it never becomes a production VM service.
const SOCKET: &str = "/run/hermit-net-control.sock";

/// Start the owned IPC bridge, or issue one bounded local controller request.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|value| value == "request") {
        return request(&args[2..]);
    }
    if args.len() != 6 {
        return Err("DOMID PORT GRANT SESSION CASE required".into());
    }
    let backend = Linux::open(
        Peer {
            domain: args[1].parse()?,
        },
        Offer {
            port: args[2].parse()?,
            grant: args[3].parse()?,
            session: args[4].parse()?,
        },
    )
    .map_err(|error| format!("IPC open: {error:?}"))?;
    let mut channel = Channel::new(backend);
    let _ = std::fs::remove_file(SOCKET);
    let listener = UnixListener::bind(SOCKET)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(SOCKET, std::fs::Permissions::from_mode(0o600))?;
    println!("NET_CONTROL_READY");
    for id in 1..=64 {
        let (mut client, _) = listener.accept()?;
        client.set_read_timeout(Some(Duration::from_secs(5)))?;
        client.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut bytes = Vec::new();
        (&mut client).take(6).read_to_end(&mut bytes)?;
        let command = control::Request::decode(&bytes)
            .map_err(|error| format!("controller command: {error:?}"))?;
        let stopping = matches!(command, control::Request::Stop);
        channel
            .send_typed(id, &command, channel.deadline_after(2_000_000_000))
            .map_err(|error| format!("controller send: {error:?}"))?;
        let (reply_id, reply) = channel
            .recv_typed::<control::Response>(channel.deadline_after(2_000_000_000))
            .map_err(|error| format!("controller reply: {error:?}"))?;
        if reply_id != id {
            return Err("uncorrelated controller response".into());
        }
        client.write_all(&reply.result.to_le_bytes())?;
        if stopping {
            channel
                .close(channel.deadline_after(2_000_000_000))
                .map_err(|error| format!("controller close: {error:?}"))?;
            std::fs::remove_file(SOCKET)?;
            println!("NET_CONTROL_PASS");
            return Ok(());
        }
    }
    Err("lab controller command budget exhausted".into())
}

/// Send a typed controller command over a local bounded root-owned connection.
fn request(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let command = match args {
        [operation, value] if operation == "attach" => control::Request::Attach(value.parse()?),
        [operation, value] if operation == "detach" => control::Request::Detach(value.parse()?),
        [operation, value] if operation == "probe" => control::Request::ProbeStale(value.parse()?),
        [operation] if operation == "stop" => control::Request::Stop,
        _ => return Err("request attach|detach|probe VALUE, or request stop".into()),
    };
    let mut bytes = [0; xen_transport::MAX_PAYLOAD];
    let length = command
        .encode(&mut bytes)
        .map_err(|error| format!("encode command: {error:?}"))?;
    let mut socket = UnixStream::connect(SOCKET)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    socket.write_all(&bytes[..length])?;
    socket.shutdown(std::net::Shutdown::Write)?;
    let mut result = [0; 4];
    socket.read_exact(&mut result)?;
    println!("{result}", result = i32::from_le_bytes(result));
    Ok(())
}
