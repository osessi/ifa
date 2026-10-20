//! Rééchantillonnage mono vers 16 kHz (rubato, synchrone par FFT), et de 16 kHz vers le débit
//! du périphérique de sortie pour le lecteur.

use crate::{VoiceError, SAMPLE_RATE};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler as _};

/// Taille de bloc d'entrée (en échantillons) du rééchantillonneur.
const CHUNK: usize = 1024;

fn audio_err(e: impl std::fmt::Display) -> VoiceError {
    VoiceError::Audio(format!("rééchantillonnage : {e}"))
}

/// Convertit un flux mono de `rate_in` Hz vers [`SAMPLE_RATE`]. Un débit déjà égal à 16 kHz
/// traverse sans modification. Le délai interne du filtre est compensé : la durée est conservée.
pub struct Resampler {
    rate_in: u32,
    rate_out: u32,
    inner: Option<Fft<f32>>,
    pending: Vec<f32>,
    scratch: Vec<f32>,
    /// Échantillons de sortie encore à écarter (délai initial du filtre).
    skip: usize,
    in_total: u64,
    out_total: u64,
}

impl Resampler {
    pub fn new(rate_in: u32) -> Result<Self, VoiceError> {
        Self::between(rate_in, SAMPLE_RATE)
    }

    /// Convertit de `rate_in` Hz vers `rate_out` Hz (le lecteur passe de 16 kHz au débit du
    /// périphérique de sortie).
    pub(crate) fn between(rate_in: u32, rate_out: u32) -> Result<Self, VoiceError> {
        if rate_in == 0 || rate_out == 0 {
            return Err(VoiceError::Audio("débit nul".into()));
        }
        let (inner, skip, scratch) = if rate_in == rate_out {
            (None, 0, Vec::new())
        } else {
            let fft = Fft::<f32>::new(
                rate_in as usize,
                rate_out as usize,
                CHUNK,
                1,
                FixedSync::Input,
            )
            .map_err(audio_err)?;
            let skip = fft.output_delay();
            let scratch = vec![0.0; fft.output_frames_max()];
            (Some(fft), skip, scratch)
        };
        Ok(Self {
            rate_in,
            rate_out,
            inner,
            pending: Vec::new(),
            scratch,
            skip,
            in_total: 0,
            out_total: 0,
        })
    }

    /// Ajoute `input` (mono, `rate_in` Hz) ; les échantillons convertis prêts sont ajoutés à `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<(), VoiceError> {
        self.in_total += input.len() as u64;
        let Some(fft) = self.inner.as_mut() else {
            self.out_total += input.len() as u64;
            out.extend_from_slice(input);
            return Ok(());
        };
        self.pending.extend_from_slice(input);
        Self::run(
            fft,
            &mut self.pending,
            &mut self.scratch,
            &mut self.skip,
            &mut self.out_total,
            out,
        )
    }

    /// Vide le filtre : à appeler une fois à la fin du flux. Le total émis correspond alors à
    /// la durée de l'entrée (au plus un échantillon d'écart).
    pub fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), VoiceError> {
        let Some(fft) = self.inner.as_mut() else {
            return Ok(());
        };
        let rate = u64::from(self.rate_in);
        let expected = (self.in_total * u64::from(self.rate_out) + rate / 2) / rate;
        // On pousse du silence jusqu'à avoir tout ce qui était dans le filtre.
        let mut guard = 0;
        while self.out_total < expected && guard < 64 {
            let missing = fft.input_frames_next().saturating_sub(self.pending.len());
            self.pending
                .extend(std::iter::repeat_n(0.0, missing.max(1)));
            Self::run(
                fft,
                &mut self.pending,
                &mut self.scratch,
                &mut self.skip,
                &mut self.out_total,
                out,
            )?;
            guard += 1;
        }
        let excess = self.out_total.saturating_sub(expected) as usize;
        out.truncate(out.len().saturating_sub(excess));
        self.out_total = expected;
        self.pending.clear();
        Ok(())
    }

    fn run(
        fft: &mut Fft<f32>,
        pending: &mut Vec<f32>,
        scratch: &mut [f32],
        skip: &mut usize,
        out_total: &mut u64,
        out: &mut Vec<f32>,
    ) -> Result<(), VoiceError> {
        loop {
            let need = fft.input_frames_next();
            if pending.len() < need {
                return Ok(());
            }
            let input = InterleavedSlice::new(&pending[..need], 1, need).map_err(audio_err)?;
            let frames_out = scratch.len();
            let mut output =
                InterleavedSlice::new_mut(scratch, 1, frames_out).map_err(audio_err)?;
            let (used, produced) = fft
                .process_into_buffer(&input, &mut output, None)
                .map_err(audio_err)?;
            pending.drain(..used);
            let dropped = (*skip).min(produced);
            *skip -= dropped;
            out.extend_from_slice(&scratch[dropped..produced]);
            *out_total += (produced - dropped) as u64;
        }
    }
}
