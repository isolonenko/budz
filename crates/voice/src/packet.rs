//! Voice datagram: `seq: u32 BE | flags: u8 | opus payload`.

pub const SAMPLE_RATE: u32 = 48_000;
pub const FRAME_MS: u32 = 20;
/// Samples per 20 ms Opus frame at 48 kHz, mono.
pub const FRAME: usize = (SAMPLE_RATE * FRAME_MS / 1000) as usize;
/// Samples per 10 ms processing block (what the echo canceller wants).
pub const BLOCK: usize = FRAME / 2;

const FLAG_SPEAKING: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub seq: u32,
    pub speaking: bool,
    pub opus: Vec<u8>,
}

impl Packet {
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(5 + self.opus.len());
        v.extend_from_slice(&self.seq.to_be_bytes());
        v.push(if self.speaking { FLAG_SPEAKING } else { 0 });
        v.extend_from_slice(&self.opus);
        v
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 5 {
            return None;
        }
        Some(Self {
            seq: u32::from_be_bytes(bytes[..4].try_into().ok()?),
            speaking: bytes[4] & FLAG_SPEAKING != 0,
            opus: bytes[5..].to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let p = Packet {
            seq: 7,
            speaking: true,
            opus: vec![1, 2, 3],
        };
        assert_eq!(Packet::decode(&p.encode()), Some(p));
        assert_eq!(Packet::decode(&[1, 2]), None);
    }
}
