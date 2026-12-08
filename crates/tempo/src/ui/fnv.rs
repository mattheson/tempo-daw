//! Deterministic 64-bit FNV-1a hasher for stable [`ElementId`](super::ElementId) derivation.

use std::hash::{Hash, Hasher};

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// Deterministic 64-bit FNV-1a hasher (avoids per-process `RandomState` seeding overhead).
pub struct FnvHasher(u64);

impl FnvHasher {
    pub fn new() -> Self {
        Self(FNV_OFFSET_BASIS)
    }

    /// Hash `key` in a single pass and return its 64-bit FNV-1a digest.
    pub fn hash_one(key: impl Hash) -> u64 {
        let mut hasher = Self::new();
        key.hash(&mut hasher);
        hasher.finish()
    }
}

impl Default for FnvHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(FNV_PRIME);
        }
    }
}
