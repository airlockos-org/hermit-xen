//! Linux AF_PACKET peer for the real-Xen standard netif lab. It uses the native
//! Linux netback interface; it does not implement a competing Xen network driver.
use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    time::{Duration, Instant},
};

#[path = "../../net_frames.rs"]
mod frames;

/// Run one isolated interface exchange; failures produce a nonzero process exit.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let client = args.first().is_some_and(|value| value == "client");
    let interface = args
        .get(usize::from(client))
        .ok_or("interface name required")?;
    let mode = args.get(1).map(String::as_str).unwrap_or("normal");
    let interface = std::ffi::CString::new(interface.as_bytes())?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let index = loop {
        let index = unsafe { libc::if_nametoindex(interface.as_ptr()) };
        if index != 0 {
            break index;
        }
        if Instant::now() >= deadline {
            return Err(io::Error::last_os_error().into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let protocol = u16::to_be(0x88b5);
    let fd = unsafe {
        libc::socket(
            libc::AF_PACKET,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            i32::from(protocol),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut request: libc::ifreq = unsafe { std::mem::zeroed() };
    if interface.as_bytes().len() >= request.ifr_name.len() {
        return Err("interface name too long".into());
    }
    for (destination, source) in request.ifr_name.iter_mut().zip(interface.as_bytes()) {
        *destination = *source as libc::c_char;
    }
    checked(unsafe { libc::ioctl(socket.as_raw_fd(), libc::SIOCGIFFLAGS as _, &mut request) })?;
    unsafe {
        request.ifr_ifru.ifru_flags |= libc::IFF_UP as libc::c_short;
    }
    checked(unsafe { libc::ioctl(socket.as_raw_fd(), libc::SIOCSIFFLAGS as _, &request) })?;
    let mut address: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    address.sll_family = libc::AF_PACKET as u16;
    address.sll_protocol = protocol;
    address.sll_ifindex = i32::try_from(index)?;
    checked(unsafe {
        libc::bind(
            socket.as_raw_fd(),
            (&raw const address).cast(),
            std::mem::size_of_val(&address) as libc::socklen_t,
        )
    })?;
    let timeout = libc::timeval {
        tv_sec: 10,
        tv_usec: 0,
    };
    checked(unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const timeout).cast(),
            std::mem::size_of_val(&timeout) as libc::socklen_t,
        )
    })?;
    if client {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            checked(unsafe {
                libc::ioctl(socket.as_raw_fd(), libc::SIOCGIFFLAGS as _, &mut request)
            })?;
            if unsafe { request.ifr_ifru.ifru_flags } & libc::IFF_RUNNING as libc::c_short != 0 {
                break;
            }
            if Instant::now() >= deadline {
                return Err("frontend carrier deadline".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    println!("NET_PEER_READY");
    let packets = if client || mode == "retain-grant" {
        frames::PACKETS
    } else {
        frames::PACKETS * 2
    };
    for sequence in 0..packets {
        let sequence = sequence % frames::PACKETS;
        if client {
            send(
                socket.as_raw_fd(),
                &mut address,
                &frames::frame(sequence, false),
            )?;
        }
        let mut buffer = [0; 4096];
        let mut sender: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
        let mut length = std::mem::size_of_val(&sender) as libc::socklen_t;
        let received = unsafe {
            libc::recvfrom(
                socket.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
                (&raw mut sender).cast(),
                &mut length,
            )
        };
        if received < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let received = usize::try_from(received)?;
        if buffer[..received] != frames::frame(sequence, client) {
            return Err(format!("unexpected Ethernet frame at sequence {sequence}").into());
        }
        if mode == "retain-grant" && !client {
            let domain: u16 = args.get(2).ok_or("fixture domain required")?.parse()?;
            let held = xen_transport::linux::diagnostics::RetainedGrant::map(
                xen_transport::Peer { domain },
                146,
            )?;
            println!("NET_PEER_RETAINED grant=146");
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                use std::io::Read;
                let mut console = String::new();
                if let Ok(file) = std::fs::File::open("/lab/xen-console/guest-pvh-smoke.log") {
                    file.take(1_048_576).read_to_string(&mut console)?;
                }
                if console.contains("HERMIT_NETFRONT_RETAINED_PASS") {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err("retained-grant quarantine deadline".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            held.release()?;
            println!("NET_PEER_RETAINED_PASS");
            return Ok(());
        }
        if !client {
            send(
                socket.as_raw_fd(),
                &mut address,
                &frames::frame(sequence, true),
            )?;
        }
    }
    println!(
        "{marker} packets={packets}",
        marker = if client {
            "NET_CLIENT_PASS"
        } else {
            "NET_PEER_PASS"
        }
    );
    Ok(())
}

/// Preserve Linux errors from one bounded native socket/interface operation.
fn checked(result: i32) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Transmit exactly one bounded fixture frame through the native Linux driver.
fn send(socket: i32, address: &mut libc::sockaddr_ll, frame: &[u8]) -> io::Result<()> {
    address.sll_halen = 6;
    address.sll_addr[..6].copy_from_slice(&frame[..6]);
    let sent = unsafe {
        libc::sendto(
            socket,
            frame.as_ptr().cast(),
            frame.len(),
            0,
            (address as *const libc::sockaddr_ll).cast(),
            std::mem::size_of::<libc::sockaddr_ll>() as libc::socklen_t,
        )
    };
    if sent == frame.len() as isize {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
