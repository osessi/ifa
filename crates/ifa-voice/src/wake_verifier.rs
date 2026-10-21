//! Per-user wake verifier, learned at enrollment: a logistic regression over the flattened
//! 16 × 96 embedding window that confirms the « Ifa » model's detections in the owner's
//! voice and room. Never used for « Fa, stop » (anyone may interrupt Ifa).

use crate::wake::{OwwEmbedding, OwwFeatures, WakeClassifier, OWW_CHUNK, OWW_WARMUP_CHUNKS};
use crate::wake::{OWW_EMBEDDING_DIM, OWW_WINDOW};
use crate::VoiceError;
use serde::{Deserialize, Serialize};

/// Flattened window size.
pub const VERIFIER_DIM: usize = OWW_WINDOW * OWW_EMBEDDING_DIM;
/// Bounds of the learned threshold.
pub const VERIFIER_MIN_THRESHOLD: f32 = 0.3;
pub const VERIFIER_MAX_THRESHOLD: f32 = 0.7;
/// Fewest positive windows to learn from.
pub const VERIFIER_MIN_POSITIVES: usize = 3;
const LAMBDA: f32 = 1e-2;
const STEPS: usize = 500;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct WakeVerifier {
    /// [`VERIFIER_DIM`] weights over the window flattened embedding by embedding.
    pub weights: Vec<f32>,
    pub bias: f32,
    /// Score from which the window is the owner saying « Ifa ».
    pub threshold: f32,
}

impl std::fmt::Debug for WakeVerifier {
    /// The weights (learned from the owner's voice) are never shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WakeVerifier")
            .field("threshold", &self.threshold)
            .finish_non_exhaustive()
    }
}

fn sigmoid(z: f32) -> f32 {
    1.0 / (1.0 + (-z).exp())
}

impl WakeVerifier {
    /// L2 logistic regression (λ = 1e-2), plain gradient descent on the flattened windows,
    /// classes weighted to count equally. Features are standardized for training and the
    /// scaling folded back into `weights` / `bias`. Threshold: midway between the lowest
    /// positive score and the highest negative score, bounded to [0.3, 0.7]. Fails with fewer
    /// than 3 positives or no negative.
    pub fn train(
        pos: &[[OwwEmbedding; OWW_WINDOW]],
        neg: &[[OwwEmbedding; OWW_WINDOW]],
    ) -> Result<Self, VoiceError> {
        if pos.len() < VERIFIER_MIN_POSITIVES || neg.is_empty() {
            return Err(VoiceError::Audio(format!(
                "vérificateur d'éveil : {} fenêtres positives (au moins {VERIFIER_MIN_POSITIVES}) et {} négatives",
                pos.len(),
                neg.len()
            )));
        }
        let rows: Vec<(&[f32], f32, f32)> = {
            let n = (pos.len() + neg.len()) as f32;
            let (wp, wn) = (n / (2.0 * pos.len() as f32), n / (2.0 * neg.len() as f32));
            pos.iter()
                .map(|w| (w.as_flattened(), 1.0, wp))
                .chain(neg.iter().map(|w| (w.as_flattened(), 0.0, wn)))
                .collect()
        };
        let n = rows.len() as f32;
        let mut mean = vec![0.0f32; VERIFIER_DIM];
        for (x, _, _) in &rows {
            mean.iter_mut().zip(*x).for_each(|(m, v)| *m += v / n);
        }
        let mut scale = vec![0.0f32; VERIFIER_DIM];
        for (x, _, _) in &rows {
            for ((s, v), m) in scale.iter_mut().zip(*x).zip(&mean) {
                *s += (v - m).powi(2) / n;
            }
        }
        // Constant dimensions carry nothing: scale 1 keeps them at 0.
        scale
            .iter_mut()
            .for_each(|s| *s = if *s > 1e-12 { s.sqrt() } else { 1.0 });
        let z: Vec<(Vec<f32>, f32, f32)> = rows
            .iter()
            .map(|(x, y, w)| {
                let x = x
                    .iter()
                    .zip(&mean)
                    .zip(&scale)
                    .map(|((v, m), s)| (v - m) / s);
                (x.collect(), *y, *w)
            })
            .collect();
        // Step 1 / L, L the smoothness bound of the weighted mean loss.
        let lipschitz = z
            .iter()
            .map(|(x, _, w)| 0.25 * w * (x.iter().map(|v| v * v).sum::<f32>() + 1.0))
            .sum::<f32>()
            / n
            + LAMBDA;
        let step = 1.0 / lipschitz;
        let (mut w, mut b) = (vec![0.0f32; VERIFIER_DIM], 0.0f32);
        let mut grad = vec![0.0f32; VERIFIER_DIM];
        for _ in 0..STEPS {
            grad.iter_mut().zip(&w).for_each(|(g, wi)| *g = LAMBDA * wi);
            let mut grad_b = 0.0;
            for (x, y, weight) in &z {
                let dot: f32 = x.iter().zip(&w).map(|(a, c)| a * c).sum();
                let err = weight * (sigmoid(dot + b) - y) / n;
                grad_b += err;
                grad.iter_mut().zip(x).for_each(|(g, v)| *g += err * v);
            }
            w.iter_mut().zip(&grad).for_each(|(wi, g)| *wi -= step * g);
            b -= step * grad_b;
        }
        // Back to raw features: w·(x − m)/s + b = (w/s)·x + (b − Σ w m / s).
        let weights: Vec<f32> = w.iter().zip(&scale).map(|(wi, s)| wi / s).collect();
        let bias = b - weights.iter().zip(&mean).map(|(wi, m)| wi * m).sum::<f32>();
        let mut verifier = Self {
            weights,
            bias,
            threshold: 0.5,
        };
        let lowest_pos = pos
            .iter()
            .map(|x| verifier.score(x))
            .fold(f32::INFINITY, f32::min);
        let highest_neg = neg.iter().map(|x| verifier.score(x)).fold(0.0, f32::max);
        verifier.threshold = ((lowest_pos + highest_neg) / 2.0)
            .clamp(VERIFIER_MIN_THRESHOLD, VERIFIER_MAX_THRESHOLD);
        Ok(verifier)
    }

    /// Probability (0..1) that `window` is the owner saying « Ifa ».
    pub fn score(&self, window: &[OwwEmbedding]) -> f32 {
        let dot: f32 = window
            .as_flattened()
            .iter()
            .zip(&self.weights)
            .map(|(x, w)| x * w)
            .sum();
        sigmoid(dot + self.bias)
    }

    /// A verifier read back from the vault: the right size, finite, threshold in bounds.
    pub fn is_valid(&self) -> bool {
        self.weights.len() == VERIFIER_DIM
            && self
                .weights
                .iter()
                .chain([&self.bias])
                .all(|v| v.is_finite())
            && (VERIFIER_MIN_THRESHOLD..=VERIFIER_MAX_THRESHOLD).contains(&self.threshold)
    }
}

/// Score and window of each full chunk of `pcm`, streamed like [`OwwWake`](crate::OwwWake)
/// after a stream start: features reset, primed window, the first [`OWW_WARMUP_CHUNKS`]
/// scores 0. A partial tail chunk is dropped.
pub fn wake_windows(
    features: &mut dyn OwwFeatures,
    classifier: &mut dyn WakeClassifier,
    pcm: &[f32],
) -> Result<Vec<(f32, [OwwEmbedding; OWW_WINDOW])>, VoiceError> {
    features.reset();
    let mut window = features.primed_window();
    pcm.as_chunks::<OWW_CHUNK>()
        .0
        .iter()
        .enumerate()
        .map(|(k, chunk)| {
            let embedding = features.push(chunk)?;
            window.rotate_left(1);
            window[OWW_WINDOW - 1] = embedding;
            let score = match k >= OWW_WARMUP_CHUNKS {
                true => classifier.score(&window)?,
                false => 0.0,
            };
            Ok((score, window))
        })
        .collect()
}
