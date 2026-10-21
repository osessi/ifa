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
/// Most gradient steps; training stops earlier once the gradient norm is below
/// [`GRAD_TOL`].
const STEPS: usize = 1000;
const GRAD_TOL: f32 = 1e-4;
/// Power iterations estimating the loss curvature (the step size).
const POWER_STEPS: usize = 30;

/// Deserializing validates like the vault does ([`WakeVerifier::is_valid`]).
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(try_from = "UncheckedVerifier")]
pub struct WakeVerifier {
    /// [`VERIFIER_DIM`] weights over the window flattened embedding by embedding.
    pub weights: Vec<f32>,
    pub bias: f32,
    /// Score from which the window is the owner saying « Ifa ».
    pub threshold: f32,
}

#[derive(Deserialize)]
struct UncheckedVerifier {
    weights: Vec<f32>,
    bias: f32,
    threshold: f32,
}

impl TryFrom<UncheckedVerifier> for WakeVerifier {
    type Error = &'static str;

    fn try_from(v: UncheckedVerifier) -> Result<Self, Self::Error> {
        let verifier = Self {
            weights: v.weights,
            bias: v.bias,
            threshold: v.threshold,
        };
        match verifier.is_valid() {
            true => Ok(verifier),
            false => Err("vérificateur d'éveil invalide"),
        }
    }
}

/// Midway between the lowest positive score and the highest negative score, bounded to
/// [[`VERIFIER_MIN_THRESHOLD`], [`VERIFIER_MAX_THRESHOLD`]].
fn threshold_between(lowest_pos: f32, highest_neg: f32) -> f32 {
    ((lowest_pos + highest_neg) / 2.0).clamp(VERIFIER_MIN_THRESHOLD, VERIFIER_MAX_THRESHOLD)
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
    /// classes weighted to count equally; step 1 / L with L the loss curvature estimated by
    /// power iteration, stopped once the gradient norm is below 1e-4. Features are standardized for training and the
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
        // L = largest eigenvalue of (0.25 / n) Σ wᵢ [zᵢ; 1][zᵢ; 1]ᵀ, plus λ. Power iteration
        // approaches it from below; gradient descent stays stable up to a step of 2 / L.
        let (mut v, mut v_b) = (vec![1.0f32; VERIFIER_DIM], 1.0f32);
        let mut curvature = 0.0f32;
        for _ in 0..POWER_STEPS {
            let norm = (v.iter().map(|x| x * x).sum::<f32>() + v_b * v_b).sqrt();
            v.iter_mut().for_each(|x| *x /= norm);
            v_b /= norm;
            let (mut u, mut u_b) = (vec![0.0f32; VERIFIER_DIM], 0.0f32);
            for (x, _, weight) in &z {
                let dot = x.iter().zip(&v).map(|(a, c)| a * c).sum::<f32>() + v_b;
                let k = 0.25 * weight * dot / n;
                u.iter_mut().zip(x).for_each(|(ui, xi)| *ui += k * xi);
                u_b += k;
            }
            curvature = (u.iter().map(|x| x * x).sum::<f32>() + u_b * u_b).sqrt();
            (v, v_b) = (u, u_b);
        }
        let step = 1.0 / (curvature + LAMBDA);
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
            if grad.iter().map(|g| g * g).sum::<f32>() + grad_b * grad_b < GRAD_TOL * GRAD_TOL {
                break;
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
        verifier.threshold = threshold_between(lowest_pos, highest_neg);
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

#[cfg(test)]
mod tests {
    use super::threshold_between;

    #[test]
    fn threshold_is_the_midpoint_bounded() {
        assert_eq!(threshold_between(0.6, 0.2), 0.4);
        assert_eq!(threshold_between(0.95, 0.85), 0.7);
        assert_eq!(threshold_between(0.2, 0.1), 0.3);
        // Overlapping scores: still the midpoint, still bounded.
        assert_eq!(threshold_between(0.4, 0.6), 0.5);
    }
}
