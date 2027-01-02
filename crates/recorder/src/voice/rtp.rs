//! Discord's voice packets on the wire: RTP (RFC 3550) with Discord's transport encryption
//! (the `rtpsize` modes). What comes out may still be end-to-end encrypted ([`super::dave`]).

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;

/// The encryption modes this client speaks, the best first. Discord always offers the second.
pub const MODES: [&str; 2] = ["aead_aes256_gcm_rtpsize", "aead_xchacha20_poly1305_rtpsize"];

const FIXED_HEADER: usize = 12;
/// The packet's number at its end, from which the nonce is made.
const NONCE_TAIL: usize = 4;
const OPUS: u8 = 120;

/// A voice packet without its transport encryption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub sequence: u16,
    pub clock: u32,
    pub ssrc: u32,
    pub payload: Vec<u8>,
}

pub enum Cipher {
    Aes(Box<Aes256Gcm>),
    XChaCha(Box<XChaCha20Poly1305>),
}

impl std::fmt::Debug for Cipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Aes(_) => "Cipher::Aes([redacted])",
            Self::XChaCha(_) => "Cipher::XChaCha([redacted])",
        })
    }
}

impl Cipher {
    pub fn new(mode: &str, key: &[u8]) -> Option<Self> {
        match mode {
            "aead_aes256_gcm_rtpsize" => Aes256Gcm::new_from_slice(key)
                .ok()
                .map(|aes| Self::Aes(Box::new(aes))),
            "aead_xchacha20_poly1305_rtpsize" => XChaCha20Poly1305::new_from_slice(key)
                .ok()
                .map(|chacha| Self::XChaCha(Box::new(chacha))),
            _ => None,
        }
    }

    /// Opens a datagram. `None` for anything that isn't an Opus packet of this call: other kinds of
    /// packets share the socket, and anyone can send datagrams to it.
    pub fn open(&self, datagram: &[u8]) -> Option<Packet> {
        let first = *datagram.first()?;
        if first >> 6 != 2 || datagram.get(1)? & 0x7f != OPUS {
            return None;
        }
        // The fixed header, the list of contributors, and the head of the extension are only
        // authenticated. The extension itself is encrypted with the sound.
        let extension = first & 0x10 != 0;
        let contributors = FIXED_HEADER + 4 * usize::from(first & 0x0f);
        let header = contributors + if extension { 4 } else { 0 };
        let sealed_end = datagram.len().checked_sub(NONCE_TAIL)?;
        let sealed = datagram.get(header..sealed_end)?;
        let mut plain = self.unseal(&datagram[..header], sealed, &datagram[sealed_end..])?;

        if first & 0x20 != 0 {
            // Padding: its last byte says how much.
            let padding = usize::from(*plain.last()?);
            plain.truncate(plain.len().checked_sub(padding)?);
        }
        if extension {
            let words = u16::from_be_bytes(datagram[contributors + 2..header].try_into().ok()?);
            let length = 4 * usize::from(words);
            if length > plain.len() {
                return None;
            }
            plain.drain(..length);
        }
        Some(Packet {
            sequence: u16::from_be_bytes(datagram[2..4].try_into().ok()?),
            clock: u32::from_be_bytes(datagram[4..8].try_into().ok()?),
            ssrc: u32::from_be_bytes(datagram[8..12].try_into().ok()?),
            payload: plain,
        })
    }

    fn unseal(&self, header: &[u8], sealed: &[u8], number: &[u8]) -> Option<Vec<u8>> {
        let mut nonce = [0; 24];
        nonce[..NONCE_TAIL].copy_from_slice(number);
        let payload = Payload {
            msg: sealed,
            aad: header,
        };
        match self {
            Self::Aes(aes) => aes.decrypt(nonce[..12].try_into().ok()?, payload),
            Self::XChaCha(chacha) => chacha.decrypt(nonce[..].try_into().ok()?, payload),
        }
        .ok()
    }
}

/// The request for this client's own public address (Discord's "IP discovery").
pub fn discovery(ssrc: u32) -> [u8; 74] {
    let mut packet = [0; 74];
    packet[1] = 1;
    packet[3] = 70;
    packet[4..8].copy_from_slice(&ssrc.to_be_bytes());
    packet
}

/// The answer to [`discovery`]: the address and port.
pub fn discovered(datagram: &[u8]) -> Option<(String, u16)> {
    if datagram.len() != 74 || datagram[..2] != [0, 2] {
        return None;
    }
    let text = datagram[8..72].split(|byte| *byte == 0).next()?;
    let address: std::net::IpAddr = std::str::from_utf8(text).ok()?.parse().ok()?;
    let port = u16::from_be_bytes([datagram[72], datagram[73]]);
    Some((address.to_string(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    /// A datagram as Discord's server sends it.
    fn sealed(mode: &str, first: u8, kind: u8, after_header: &[u8], plain: &[u8]) -> Vec<u8> {
        let mut datagram = vec![first, kind, 0x12, 0x34, 0, 0, 0x03, 0xc0, 0, 0, 0x10, 0x01];
        datagram.extend(after_header);
        let number = [0, 0, 1, 9];
        let mut nonce = [0; 24];
        nonce[..4].copy_from_slice(&number);
        let payload = Payload {
            msg: plain,
            aad: &datagram,
        };
        let encrypted = match Cipher::new(mode, &KEY).unwrap() {
            Cipher::Aes(aes) => aes.encrypt(nonce[..12].try_into().unwrap(), payload),
            Cipher::XChaCha(chacha) => chacha.encrypt(nonce[..].try_into().unwrap(), payload),
        }
        .unwrap();
        datagram.extend(encrypted);
        datagram.extend(number);
        datagram
    }

    fn packet(payload: &[u8]) -> Option<Packet> {
        Some(Packet {
            sequence: 0x1234,
            clock: 960,
            ssrc: 0x1001,
            payload: payload.to_vec(),
        })
    }

    #[test]
    fn both_modes_open_plain_extended_listed_and_padded_packets() {
        for mode in MODES {
            let cipher = Cipher::new(mode, &KEY).unwrap();
            assert_eq!(
                cipher.open(&sealed(mode, 0x80, 120, &[], b"opus")),
                packet(b"opus")
            );
            // The marker bit doesn't matter.
            assert_eq!(
                cipher.open(&sealed(mode, 0x80, 0xf8, &[], b"opus")),
                packet(b"opus")
            );
            // An extension of two words: its head in the clear, its content encrypted.
            let head = [0xbe, 0xde, 0, 2];
            let extended = sealed(mode, 0x90, 120, &head, b"12345678opus");
            assert_eq!(cipher.open(&extended), packet(b"opus"));
            // Two contributors before the extension.
            let listed = [&[1; 8][..], &head].concat();
            let extended = sealed(mode, 0x92, 120, &listed, b"12345678opus");
            assert_eq!(cipher.open(&extended), packet(b"opus"));
            // Padding of three bytes.
            assert_eq!(
                cipher.open(&sealed(mode, 0xa0, 120, &[], b"opus\0\0\x03")),
                packet(b"opus")
            );
        }
    }

    #[test]
    fn what_was_changed_or_is_something_else_is_nothing() {
        let mode = MODES[0];
        let cipher = Cipher::new(mode, &KEY).unwrap();
        let good = sealed(mode, 0x80, 120, &[], b"opus");
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 1;
            assert_eq!(cipher.open(&bad), None, "byte {at}");
            assert_eq!(cipher.open(&good[..at]), None, "the first {at} bytes");
        }
        // Another payload type, an extension and padding longer than the packet.
        assert_eq!(cipher.open(&sealed(mode, 0x80, 101, &[], b"video")), None);
        assert_eq!(
            cipher.open(&sealed(mode, 0x90, 120, &[0xbe, 0xde, 0xff, 0xff], b"opus")),
            None
        );
        assert_eq!(cipher.open(&sealed(mode, 0xa0, 120, &[], b"opus\xff")), None);
        assert!(Cipher::new("xsalsa20_poly1305", &KEY).is_none());
        assert!(Cipher::new(mode, &KEY[1..]).is_none());
    }

    #[test]
    fn the_own_address() {
        let request = discovery(0x0102_0304);
        assert_eq!(request[..8], [0, 1, 0, 70, 1, 2, 3, 4]);
        let mut answer = request;
        answer[1] = 2;
        answer[8..19].copy_from_slice(b"203.0.113.5");
        answer[72..].copy_from_slice(&50_004u16.to_be_bytes());
        assert_eq!(discovered(&answer), Some(("203.0.113.5".to_owned(), 50_004)));
        assert_eq!(discovered(&request), None);
        answer[8] = b'x';
        assert_eq!(discovered(&answer), None);
    }
}
