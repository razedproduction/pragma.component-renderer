//! The frame capture hash (architecture §15): a hash of everything a frame consists of on
//! the CPU side, equal on one and on N workers.

/// FNV-1a, 64 bits: small, deterministic, the same on every platform.
///
/// Long inputs (the frame's ring, uploads) are hashed a 64-bit little-endian word at a time in
/// four independent lanes, each step a bijection of its lane, folded into the state at the end:
/// byte-at-a-time FNV costs a dependent multiply per byte, about 1.7 ms for the megabyte of debug
/// lines in pragma.engine's sandbox, which this makes about 30 times cheaper. Any change of the
/// input still changes the hash; the values differ from byte-wise FNV-1a.
///
/// Recorded frame streams store these values and replay compares them (`replay.rs`), so the
/// algorithm is part of the stream format: changing it needs a new version in the stream's magic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fnv(u64);

const PRIME: u64 = 0x0100_0000_01b3;
/// Bytes per block of the lanes: four words.
const BLOCK: usize = 32;

impl Default for Fnv {
    fn default() -> Self {
        Self::new()
    }
}

impl Fnv {
    pub(crate) const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    pub(crate) fn bytes(&mut self, bytes: &[u8]) {
        let (blocks, rest) = bytes.as_chunks::<BLOCK>();
        if !blocks.is_empty() {
            let mut lanes = [
                self.0,
                self.0.rotate_left(16),
                self.0.rotate_left(32),
                self.0.rotate_left(48),
            ];
            for block in blocks {
                let (words, _) = block.as_chunks::<8>();
                for (lane, word) in lanes.iter_mut().zip(words) {
                    // The rotation carries the high bits' changes down to the next multiply.
                    *lane = (*lane ^ u64::from_le_bytes(*word))
                        .wrapping_mul(PRIME)
                        .rotate_left(31);
                }
            }
            for lane in lanes {
                self.0 = (self.0 ^ lane).wrapping_mul(PRIME);
            }
        }
        for byte in rest {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(PRIME);
        }
    }

    pub(crate) fn u32(&mut self, value: u32) {
        self.bytes(&value.to_le_bytes());
    }

    pub(crate) fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    pub(crate) fn f32s(&mut self, values: &[f32]) {
        for value in values {
            self.u32(value.to_bits());
        }
    }

    pub(crate) fn str(&mut self, value: &str) {
        self.u64(value.len() as u64);
        self.bytes(value.as_bytes());
    }

    pub(crate) const fn finish(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(bytes: &[u8]) -> u64 {
        let mut fnv = Fnv::new();
        fnv.bytes(bytes);
        fnv.finish()
    }

    #[test]
    fn short_inputs_are_plain_fnv_1a() {
        // The published 64-bit FNV-1a of "a" and of "foobar".
        assert_eq!(hash(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(hash(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn long_inputs_keep_the_value_stored_in_recorded_streams() {
        // Computed independently from the description above. A new value makes recorded streams
        // diverge: bump the version in `replay.rs` with it.
        let bytes: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        assert_eq!(hash(&bytes), 0x1537_d42a_6f0f_5631);
    }

    #[test]
    fn every_byte_of_a_long_input_counts() {
        let base: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        let reference = hash(&base);
        assert_eq!(reference, hash(&base), "deterministic");
        for at in 0..base.len() {
            for bit in [0u8, 3, 7] {
                let mut changed = base.clone();
                changed[at] ^= 1 << bit;
                assert_ne!(hash(&changed), reference, "byte {at}, bit {bit}");
            }
        }
        // Words swapped between lanes and a shorter input are different frames too.
        let mut swapped = base.clone();
        swapped.swap(0, 8);
        assert_ne!(hash(&swapped), reference);
        assert_ne!(hash(&base[..999]), reference);
    }
}
