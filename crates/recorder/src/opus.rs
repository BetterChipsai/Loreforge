//! What the recorder needs to know about Opus packets (RFC 6716, section 3): how long one is, and
//! how to make silence. It never decodes one.

/// The sample rate of every time in a recording. Opus in Ogg always counts in 48 kHz.
pub const SAMPLE_RATE: u64 = 48_000;
/// The longest an Opus packet may be: 120 ms.
const LONGEST: u64 = 5_760;

/// How many samples a packet holds, or `None` if it isn't an Opus packet.
pub fn samples(packet: &[u8]) -> Option<u64> {
    let toc = *packet.first()?;
    let config = toc >> 3;
    let frame: u64 = match config {
        // SILK: 10, 20, 40 and 60 ms.
        0..=11 => [480, 960, 1_920, 2_880][usize::from(config % 4)],
        // Hybrid: 10 and 20 ms.
        12..=15 => [480, 960][usize::from(config % 2)],
        // CELT: 2.5, 5, 10 and 20 ms.
        _ => [120, 240, 480, 960][usize::from(config % 4)],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u64::from(packet.get(1)? & 0x3f),
    };
    let samples = frame * frames;
    (samples > 0 && samples <= LONGEST).then_some(samples)
}

/// The shortest silence there is: 2.5 ms.
pub const SHORTEST_SILENCE: u64 = 120;

/// A packet of silence of at most `samples`, and how many samples it is. `None` if that is less
/// than [`SHORTEST_SILENCE`]. They are the packets Discord's own clients send when somebody stops
/// speaking (`F8 FF FE`), and their shorter siblings.
pub fn silence(samples: u64) -> Option<([u8; 3], u64)> {
    [(0xf8, 960), (0xf0, 480), (0xe8, 240), (0xe0, SHORTEST_SILENCE)]
        .into_iter()
        .find(|(_, length)| *length <= samples)
        .map(|(toc, length)| ([toc, 0xff, 0xfe], length))
}

/// Whether a packet is one of Discord's packets of silence.
pub fn is_silence(packet: &[u8]) -> bool {
    packet == [0xf8, 0xff, 0xfe]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_length_of_a_packet() {
        // 20 ms: hybrid and CELT, as Discord's clients send, mono and stereo.
        assert_eq!(samples(&[0x78, 1, 2]), Some(960));
        assert_eq!(samples(&[0xfc, 1, 2]), Some(960));
        // SILK, 60 ms.
        assert_eq!(samples(&[3 << 3]), Some(2_880));
        // Two frames of 20 ms, and a counted number of them.
        assert_eq!(samples(&[0xf9, 1]), Some(1_920));
        assert_eq!(samples(&[0xfb, 3, 1]), Some(2_880));
        // Nothing, no frames, more than 120 ms, and a count that is cut off.
        assert_eq!(samples(&[]), None);
        assert_eq!(samples(&[0xfb, 0]), None);
        assert_eq!(samples(&[0xfb, 7]), None);
        assert_eq!(samples(&[0xfb]), None);
    }

    #[test]
    fn silence_is_as_long_as_it_says() {
        for (asked, length) in [(5_000, 960), (960, 960), (959, 480), (300, 240), (120, 120)] {
            let (packet, given) = silence(asked).unwrap();
            assert_eq!(given, length);
            assert_eq!(samples(&packet), Some(length));
        }
        assert_eq!(silence(119), None);
        assert!(is_silence(&silence(960).unwrap().0));
    }
}
