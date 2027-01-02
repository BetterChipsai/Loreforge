//! The checksum of ZIP archives (CRC-32, ISO-HDLC).

const TABLE: [[u32; 256]; 8] = table();

const fn table() -> [[u32; 256]; 8] {
    let mut table = [[0; 256]; 8];
    let mut byte = 0;
    while byte < 256 {
        let mut value = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 {
                (value >> 1) ^ 0xedb8_8320
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[0][byte] = value;
        byte += 1;
    }
    let mut slice = 1;
    while slice < 8 {
        let mut byte = 0;
        while byte < 256 {
            let before = table[slice - 1][byte];
            table[slice][byte] = (before >> 8) ^ table[0][(before & 0xff) as usize];
            byte += 1;
        }
        slice += 1;
    }
    table
}

#[derive(Debug, Clone)]
pub struct Crc32(u32);

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}

impl Crc32 {
    pub fn new() -> Self {
        Self(!0)
    }

    /// Eight bytes at a time: a recording has hundreds of megabytes.
    pub fn update(&mut self, bytes: &[u8]) {
        let (eights, rest) = bytes.as_chunks::<8>();
        for eight in eights {
            let low = self.0 ^ u32::from_le_bytes([eight[0], eight[1], eight[2], eight[3]]);
            let low = low.to_le_bytes();
            self.0 = TABLE[7][usize::from(low[0])]
                ^ TABLE[6][usize::from(low[1])]
                ^ TABLE[5][usize::from(low[2])]
                ^ TABLE[4][usize::from(low[3])]
                ^ TABLE[3][usize::from(eight[4])]
                ^ TABLE[2][usize::from(eight[5])]
                ^ TABLE[1][usize::from(eight[6])]
                ^ TABLE[0][usize::from(eight[7])];
        }
        for byte in rest {
            self.0 = (self.0 >> 8) ^ TABLE[0][usize::from(self.0 as u8 ^ byte)];
        }
    }

    pub fn value(&self) -> u32 {
        !self.0
    }
}

/// The checksum of `bytes`.
pub fn of(bytes: &[u8]) -> u32 {
    let mut crc = Crc32::new();
    crc.update(bytes);
    crc.value()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_checksums() {
        assert_eq!(of(b""), 0);
        assert_eq!(of(b"123456789"), 0xcbf4_3926);
        assert_eq!(of(b"The quick brown fox jumps over the lazy dog"), 0x414f_a339);
    }

    #[test]
    fn the_pieces_dont_matter() {
        let bytes: Vec<u8> = (0..1_000u32).map(|n| (n * 31) as u8).collect();
        for at in [0, 1, 7, 8, 9, 500, 999] {
            let mut crc = Crc32::new();
            crc.update(&bytes[..at]);
            crc.update(&bytes[at..]);
            assert_eq!(crc.value(), of(&bytes));
        }
    }
}
