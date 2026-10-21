//! Per-user wake verifier learned at enrollment, and its use by `OwwWake`.

use ifa_voice::wake::{
    OwwEmbedding, OwwFeatures, WakeClassifier, OWW_CHUNK, OWW_EMBEDDING_DIM, OWW_WARMUP_CHUNKS,
    OWW_WINDOW,
};
use ifa_voice::{
    wake_windows, OwwWake, Segment, VoiceError, WakeDetector, WakeMatch, WakeVerifier,
};

const DIM: usize = OWW_WINDOW * OWW_EMBEDDING_DIM;

/// xorshift32 + Box–Muller: deterministic Gaussian noise without a dependency.
struct Gauss(u32);

impl Gauss {
    fn uniform(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 + 1.0) / (u32::MAX as f32 + 2.0)
    }

    fn next(&mut self) -> f32 {
        let (u, v) = (self.uniform(), self.uniform());
        (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * v).cos()
    }
}

/// `n` windows around `center` (one value per flattened dimension), noise σ = 1.
fn cloud(rng: &mut Gauss, center: &[f32], n: usize) -> Vec<[OwwEmbedding; OWW_WINDOW]> {
    (0..n)
        .map(|_| {
            let mut w = [[0.0; OWW_EMBEDDING_DIM]; OWW_WINDOW];
            for (i, v) in w.iter_mut().flatten().enumerate() {
                *v = center[i] + rng.next();
            }
            w
        })
        .collect()
}

fn centers(rng: &mut Gauss) -> (Vec<f32>, Vec<f32>) {
    let a: Vec<f32> = (0..DIM).map(|_| rng.next()).collect();
    // Shifted by 0.3 σ per dimension: overlapping in each one, separable as a whole.
    let b: Vec<f32> = a.iter().map(|v| v + 0.3).collect();
    (a, b)
}

#[test]
fn verifier_separates_clusters() {
    let mut rng = Gauss(0x1FA);
    let (neg_c, pos_c) = centers(&mut rng);
    let pos = cloud(&mut rng, &pos_c, 15);
    let neg = cloud(&mut rng, &neg_c, 120);
    let v = WakeVerifier::train(&pos, &neg).unwrap();
    assert_eq!(v.weights.len(), DIM);
    // Held-out windows of both clouds.
    let test_pos = cloud(&mut rng, &pos_c, 100);
    let test_neg = cloud(&mut rng, &neg_c, 100);
    let right = test_pos
        .iter()
        .filter(|w| v.score(&w[..]) >= v.threshold)
        .count()
        + test_neg
            .iter()
            .filter(|w| v.score(&w[..]) < v.threshold)
            .count();
    let accuracy = right as f32 / 200.0;
    assert!(accuracy >= 0.95, "accuracy {accuracy}");
}

#[test]
fn verifier_needs_three_positives() {
    let mut rng = Gauss(7);
    let (neg_c, pos_c) = centers(&mut rng);
    let neg = cloud(&mut rng, &neg_c, 20);
    assert!(WakeVerifier::train(&cloud(&mut rng, &pos_c, 2), &neg).is_err());
    assert!(WakeVerifier::train(&cloud(&mut rng, &pos_c, 3), &neg).is_ok());
}

#[test]
fn verifier_threshold_bounded() {
    let mut rng = Gauss(11);
    let (neg_c, pos_c) = centers(&mut rng);
    // Far apart: the midpoint would be ≈ 0.5 anyway; identical clouds: scores all alike.
    let far: Vec<f32> = pos_c.iter().map(|v| v + 5.0).collect();
    for (p, n) in [(&far, &neg_c), (&neg_c, &neg_c), (&pos_c, &neg_c)] {
        let v = WakeVerifier::train(&cloud(&mut rng, p, 5), &cloud(&mut rng, n, 30)).unwrap();
        assert!((0.3..=0.7).contains(&v.threshold), "{}", v.threshold);
    }
}

#[test]
fn verifier_roundtrip_serde() {
    let mut rng = Gauss(3);
    let (neg_c, pos_c) = centers(&mut rng);
    let v = WakeVerifier::train(&cloud(&mut rng, &pos_c, 4), &cloud(&mut rng, &neg_c, 10)).unwrap();
    let back: WakeVerifier = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
    assert_eq!(back, v);
    // Deserializing validates like the vault does.
    for bad in [
        WakeVerifier {
            threshold: 0.9,
            ..v.clone()
        },
        WakeVerifier {
            weights: vec![0.0; 3],
            ..v.clone()
        },
    ] {
        let json = serde_json::to_string(&bad).unwrap();
        assert!(serde_json::from_str::<WakeVerifier>(&json).is_err());
    }
}

/// Fake features: a chunk's embedding repeats its mean value.
struct MeanFeatures;

impl OwwFeatures for MeanFeatures {
    fn reset(&mut self) {}
    fn push(&mut self, chunk: &[f32]) -> Result<OwwEmbedding, VoiceError> {
        Ok([chunk.iter().sum::<f32>() / chunk.len() as f32; OWW_EMBEDDING_DIM])
    }
    fn primed_window(&self) -> [OwwEmbedding; OWW_WINDOW] {
        [[0.0; OWW_EMBEDDING_DIM]; OWW_WINDOW]
    }
}

/// Fake classifier: the value of the window's last embedding (or a constant).
struct Last(Option<f32>);

impl WakeClassifier for Last {
    fn score(&mut self, window: &[OwwEmbedding]) -> Result<f32, VoiceError> {
        Ok(self.0.unwrap_or(window[OWW_WINDOW - 1][0]))
    }
}

/// A verifier that only looks at its bias: accepts everything (`true`) or nothing.
fn fixed_verifier(accept: bool) -> WakeVerifier {
    WakeVerifier {
        weights: vec![0.0; DIM],
        bias: if accept { 10.0 } else { -10.0 },
        threshold: 0.5,
    }
}

/// 3 s stream: one 80 ms « word » at 2 s, then silence.
fn isolated_word() -> (Vec<f32>, Segment) {
    let mut pcm = vec![0.0; 48_000];
    pcm[32_000..33_280].fill(0.9);
    let start = 28_800;
    let seg = Segment {
        start_sample: start as u64,
        start_ms: start as u64 / 16,
        speech_start: 1_600,
        speech_end: 33_280 - start + 1_000,
        ..Segment::whole(pcm[start..].to_vec(), false)
    };
    (pcm, seg)
}

fn detector(stop: Option<f32>, verifier: Option<WakeVerifier>) -> OwwWake {
    let mut d = OwwWake::new(
        Box::new(MeanFeatures),
        vec![Box::new(Last(None))],
        Box::new(Last(Some(stop.unwrap_or(0.0)))),
    );
    d.set_verifier(verifier);
    d
}

fn run(d: &mut OwwWake) -> WakeMatch {
    let (pcm, seg) = isolated_word();
    d.feed(&pcm).unwrap();
    d.check(&seg).unwrap()
}

#[test]
fn oww_wake_applies_verifier() {
    let wake = WakeMatch::Wake {
        command: String::new(),
    };
    assert_eq!(run(&mut detector(None, None)), wake);
    assert_eq!(run(&mut detector(None, Some(fixed_verifier(true)))), wake);
    assert_eq!(
        run(&mut detector(None, Some(fixed_verifier(false)))),
        WakeMatch::None
    );
    // Removing the verifier restores the base model alone.
    let mut d = detector(None, Some(fixed_verifier(false)));
    d.set_verifier(None);
    assert_eq!(run(&mut d), wake);
}

#[test]
fn stop_ignores_verifier() {
    let mut d = detector(Some(0.9), Some(fixed_verifier(false)));
    assert_eq!(run(&mut d), WakeMatch::Stop);
    let mut d = detector(Some(0.9), Some(fixed_verifier(false)));
    d.set_speaking(true);
    assert_eq!(run(&mut d), WakeMatch::Stop);
}

#[test]
fn wake_windows_one_per_chunk_like_the_stream() {
    let pcm: Vec<f32> = (0..8 * OWW_CHUNK + 100)
        .map(|i| (i / OWW_CHUNK) as f32)
        .collect();
    let windows = wake_windows(&mut MeanFeatures, &mut Last(None), &pcm).unwrap();
    // The partial tail chunk is not scored.
    assert_eq!(windows.len(), 8);
    for (k, (score, window)) in windows.iter().enumerate() {
        let expected = if k < OWW_WARMUP_CHUNKS { 0.0 } else { k as f32 };
        assert_eq!(*score, expected, "chunk {k}");
        assert_eq!(window[OWW_WINDOW - 1][0], k as f32);
    }
}
