//! Per-peer jitter buffer: reorders packets and smooths arrival jitter.

use std::collections::BTreeMap;

/// Packets buffered before playback starts (3 × 20 ms).
const TARGET: usize = 3;
/// More than this and we skip ahead to cut latency.
const MAX: usize = 12;
/// Consecutive misses after which the peer is considered silent and we rebuffer.
const MAX_MISSES: u32 = 5;

pub enum Pop {
    /// The next packet's Opus payload.
    Packet(Vec<u8>, bool),
    /// A packet is missing: run loss concealment.
    Lost,
    /// Nothing to play (not started, or the peer went quiet).
    Silence,
}

#[derive(Default)]
pub struct JitterBuffer {
    packets: BTreeMap<u32, (Vec<u8>, bool)>,
    next: Option<u32>,
    playing: bool,
    misses: u32,
}

impl JitterBuffer {
    pub fn push(&mut self, seq: u32, opus: Vec<u8>, speaking: bool) {
        if self
            .next
            .is_some_and(|n| seq.wrapping_sub(n) > u32::MAX / 2)
        {
            return; // late: already played or concealed
        }
        self.packets.insert(seq, (opus, speaking));
        if self.packets.len() > MAX {
            // Way behind: jump to the newest TARGET packets.
            let keep_from = *self.packets.keys().rev().nth(TARGET - 1).unwrap_or(&seq);
            self.packets = self.packets.split_off(&keep_from);
            self.next = Some(keep_from);
        }
    }

    pub fn pop(&mut self) -> Pop {
        if !self.playing {
            if self.packets.len() < TARGET {
                return Pop::Silence;
            }
            self.playing = true;
            self.next = self.packets.keys().next().copied();
            self.misses = 0;
        }
        let Some(next) = self.next else {
            return Pop::Silence;
        };
        self.next = Some(next.wrapping_add(1));
        match self.packets.remove(&next) {
            Some((opus, speaking)) => {
                self.misses = 0;
                Pop::Packet(opus, speaking)
            }
            None => {
                self.misses += 1;
                if self.misses >= MAX_MISSES || (self.packets.is_empty() && self.misses > 1) {
                    self.playing = false;
                    self.next = None;
                    Pop::Silence
                } else {
                    Pop::Lost
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq_of(p: Pop) -> Option<u8> {
        match p {
            Pop::Packet(v, _) => Some(v[0]),
            _ => None,
        }
    }

    #[test]
    fn buffers_then_reorders_and_conceals() {
        let mut j = JitterBuffer::default();
        j.push(1, vec![1], true);
        assert!(matches!(j.pop(), Pop::Silence), "waits for TARGET packets");
        j.push(0, vec![0], true);
        j.push(3, vec![3], true);
        j.push(4, vec![4], true);
        assert_eq!(seq_of(j.pop()), Some(0));
        assert_eq!(seq_of(j.pop()), Some(1));
        assert!(matches!(j.pop(), Pop::Lost), "seq 2 missing");
        assert_eq!(seq_of(j.pop()), Some(3));
        j.push(2, vec![2], true); // too late
        assert_eq!(seq_of(j.pop()), Some(4));
    }

    #[test]
    fn goes_silent_when_stream_stops() {
        let mut j = JitterBuffer::default();
        for s in 0..3 {
            j.push(s, vec![s as u8], true);
        }
        for _ in 0..3 {
            assert!(matches!(j.pop(), Pop::Packet(..)));
        }
        assert!(matches!(j.pop(), Pop::Lost));
        assert!(matches!(j.pop(), Pop::Silence));
    }
}
