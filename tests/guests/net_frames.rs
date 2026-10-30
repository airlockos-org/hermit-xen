//! Deterministic Ethernet specimens for independent frontend/backend lab peers.
//! They use the local experimental EtherType 0x88b5 without IP configuration.

/// More than two full netif ring rotations with varying ordinary Ethernet sizes.
pub const PACKETS: u32 = 600;

/// Construct the exact frame expected for one sequence and direction. Inputs
/// come from the finite fixture loop; no peer-selected length drives allocation.
pub fn frame(sequence: u32, reply: bool) -> Vec<u8> {
    let length = 64 + ((sequence as usize * 73) % 1437);
    let mut bytes = vec![0; length];
    let client = [2, 0x16, 0x3e, 0, 0, 0x42];
    let server = [2, 0x16, 0x3e, 0, 0, 1];
    bytes[..6].copy_from_slice(if reply { &client } else { &server });
    bytes[6..12].copy_from_slice(if reply { &server } else { &client });
    bytes[12..14].copy_from_slice(&[0x88, 0xb5]);
    bytes[14..18].copy_from_slice(&sequence.to_be_bytes());
    bytes[18] = u8::from(reply);
    for (index, byte) in bytes.iter_mut().enumerate().skip(19) {
        *byte = (index as u32 ^ sequence) as u8;
    }
    bytes
}
