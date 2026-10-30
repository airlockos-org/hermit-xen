//! Small lab-only IPC commands from the trusted Xen lifecycle controller. They
//! authorize explicit peers and retire leases before domain destruction/reuse;
//! Ethernet guests cannot send these messages or choose their backend identity.

use xen_transport::{Error, Kind, MAX_PAYLOAD, Wire};

/// A single explicit controller operation, independent of Ethernet descriptors.
#[derive(Debug)]
pub enum Request {
    /// Reserve the exact selected frontend domain.
    Attach(
        /// Toolstack-observed domain, never obtained from guest packets.
        u16,
    ),
    /// Retire the exact local interface lifetime before domain reuse.
    Detach(
        /// Previously returned nonreused local handle.
        u32,
    ),
    /// Exercise raw ABI rejection of an already retired lifetime.
    ProbeStale(
        /// Retired handle, deliberately not a newly minted capability.
        u32,
    ),
    /// Stop the fixture after the controller has retired every usable lease.
    Stop,
}

impl Wire for Request {
    const KIND: Kind = Kind::Request;

    /// Encode one bounded fixed-size lab command with an explicit operation tag.
    fn encode(&self, output: &mut [u8; MAX_PAYLOAD]) -> Result<usize, Error> {
        match self {
            Self::Attach(peer) => {
                output[0] = 1;
                output[1..3].copy_from_slice(&peer.to_le_bytes());
                Ok(3)
            }
            Self::Detach(handle) | Self::ProbeStale(handle) => {
                output[0] = if matches!(self, Self::Detach(_)) {
                    2
                } else {
                    3
                };
                output[1..5].copy_from_slice(&handle.to_le_bytes());
                Ok(5)
            }
            Self::Stop => {
                output[0] = 4;
                Ok(1)
            }
        }
    }

    /// Reject noncanonical lengths/tags before accessing any command fields.
    fn decode(bytes: &[u8]) -> Result<Self, Error> {
        match bytes {
            [1, a, b] => Ok(Self::Attach(u16::from_le_bytes([*a, *b]))),
            [tag @ (2 | 3), a, b, c, d] => {
                let handle = u32::from_le_bytes([*a, *b, *c, *d]);
                Ok(if *tag == 2 {
                    Self::Detach(handle)
                } else {
                    Self::ProbeStale(handle)
                })
            }
            [4] => Ok(Self::Stop),
            _ => Err(Error::Malformed),
        }
    }
}

/// Native result of the exact correlated command; negative errno remains negative.
#[derive(Debug)]
pub struct Response {
    /// Handle/status on success, otherwise the unchanged kernel error.
    pub result: i32,
}

impl Wire for Response {
    const KIND: Kind = Kind::Response;

    /// Preserve the full native signed result without inventing success on error.
    fn encode(&self, output: &mut [u8; MAX_PAYLOAD]) -> Result<usize, Error> {
        output[..4].copy_from_slice(&self.result.to_le_bytes());
        Ok(4)
    }

    /// Accept exactly one correlated native result.
    fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let [a, b, c, d] = bytes else {
            return Err(Error::Malformed);
        };
        Ok(Self {
            result: i32::from_le_bytes([*a, *b, *c, *d]),
        })
    }
}
