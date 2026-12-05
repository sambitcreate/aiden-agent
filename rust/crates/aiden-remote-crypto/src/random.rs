//! Randomness seam: `crypto.randomBytes` in production, a seeded stream in tests.

use std::sync::Mutex;

use sha2::{Digest, Sha256};

use crate::CryptoError;

/// A source of random bytes (`randomBytes(size)` in TS dependencies).
pub trait RandomSource: Send + Sync {
    /// Fill `buf` with random bytes.
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError>;

    /// `size` random bytes.
    fn bytes(&self, size: usize) -> Result<Vec<u8>, CryptoError> {
        let mut out = vec![0_u8; size];
        self.fill(&mut out)?;
        Ok(out)
    }
}

/// The operating system's CSPRNG (`getrandom`).
#[derive(Debug, Default, Clone, Copy)]
pub struct OsRandom;

impl RandomSource for OsRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        getrandom::fill(buf).map_err(|_| CryptoError::Random)
    }
}

/// A deterministic byte stream for tests: SHA-256 in counter mode over a seed. Never use it for
/// real key material.
#[derive(Debug)]
pub struct SeededRandom {
    state: Mutex<(u64, [u8; 32])>,
}

impl SeededRandom {
    /// A stream seeded with `seed`.
    pub fn new(seed: u64) -> Self {
        let digest: [u8; 32] = Sha256::digest(seed.to_be_bytes()).into();
        Self { state: Mutex::new((0, digest)) }
    }
}

impl RandomSource for SeededRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        let mut guard = self.state.lock().map_err(|_| CryptoError::Random)?;
        for chunk in buf.chunks_mut(32) {
            let (counter, seed) = &mut *guard;
            let mut hasher = Sha256::new();
            hasher.update(*seed);
            hasher.update(counter.to_be_bytes());
            let block: [u8; 32] = hasher.finalize().into();
            *counter += 1;
            chunk.copy_from_slice(&block[..chunk.len()]);
        }
        Ok(())
    }
}
