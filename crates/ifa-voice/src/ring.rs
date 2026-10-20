//! Tampon circulaire des dernières 1,5 s d'audio (pré-roll du mot d'éveil et de la voix).

use crate::SAMPLE_RATE;

/// Capacité : 1,5 s à 16 kHz.
pub const RING_CAPACITY: usize = SAMPLE_RATE as usize * 3 / 2;

/// Conserve les [`RING_CAPACITY`] derniers échantillons poussés.
pub struct Ring {
    buf: Vec<f32>,
    /// Prochaine position d'écriture.
    head: usize,
    len: usize,
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

impl Ring {
    pub fn new() -> Self {
        Self {
            buf: vec![0.0; RING_CAPACITY],
            head: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        // Au-delà de la capacité, seuls les derniers échantillons comptent.
        let samples = &samples[samples.len().saturating_sub(RING_CAPACITY)..];
        let first = samples.len().min(RING_CAPACITY - self.head);
        self.buf[self.head..self.head + first].copy_from_slice(&samples[..first]);
        let rest = samples.len() - first;
        self.buf[..rest].copy_from_slice(&samples[first..]);
        self.head = (self.head + samples.len()) % RING_CAPACITY;
        self.len = (self.len + samples.len()).min(RING_CAPACITY);
    }

    /// Les `n` derniers échantillons, du plus ancien au plus récent (moins si le tampon en
    /// contient moins).
    pub fn last(&self, n: usize) -> Vec<f32> {
        let n = n.min(self.len);
        let start = (self.head + RING_CAPACITY - n) % RING_CAPACITY;
        let first = n.min(RING_CAPACITY - start);
        let mut out = Vec::with_capacity(n);
        out.extend_from_slice(&self.buf[start..start + first]);
        out.extend_from_slice(&self.buf[..n - first]);
        out
    }
}
