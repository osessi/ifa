//! Empreinte vocale : fbank Kaldi (Rust), embedding WeSpeaker ResNet34 (ONNX), cosinus.
//!
//! L'empreinte du propriétaire est la moyenne normalisée des embeddings de fenêtres de 3 s
//! (pas de 1,5 s) d'un enregistrement d'au moins 20 s de parole. Elle se range dans le coffre
//! du système (`ifa_vault::VOICEPRINT_ENTRY`, octets de [`Voiceprint::to_bytes`]), jamais dans
//! la base ni sur disque en clair. Ses valeurs ne doivent jamais être journalisées : son
//! `Debug` n'affiche que la dimension.

use crate::gate::{rms, FLOOR_RMS};
use crate::{session, ModelPaths, VoiceError, FRAME, SAMPLE_RATE};
use ndarray::Array2;
use ort::session::Session;
use ort::value::Tensor;
use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;
use std::fmt;

/// Seuil de cosinus pour accepter une commande (spike §3 : 0,50 à 0,55 sur WeSpeaker).
pub const ACCEPT_THRESHOLD: f32 = 0.50;
/// Seuil plus souple pour les commandes très courtes (« Fa, stop »), moins bien notées.
pub const STOP_THRESHOLD: f32 = 0.40;
/// Dimension des embeddings de WeSpeaker ResNet34.
pub const EMBEDDING_DIM: usize = 256;

/// Bandes mel de la fbank.
const MEL_BANDS: usize = 80;
/// Fenêtre d'analyse : 25 ms.
const WINDOW: usize = 400;
/// Pas d'analyse : 10 ms.
const HOP: usize = 160;
const NFFT: usize = 512;
const PREEMPHASIS: f32 = 0.97;
/// Fréquence basse du banc de filtres mel (Kaldi).
const LOW_FREQ: f32 = 20.0;

/// Fenêtres d'enrôlement : 3 s, pas de 1,5 s.
const ENROLL_WINDOW: usize = 3 * SAMPLE_RATE as usize;
const ENROLL_HOP: usize = ENROLL_WINDOW / 2;
/// Parole minimale pour enrôler : 20 s.
const ENROLL_MIN_SPEECH: usize = 20 * SAMPLE_RATE as usize;

/// Calcule un embedding de locuteur ; permet d'injecter un faux modèle dans les tests des
/// couches supérieures. `Send` : le moteur vocal l'utilise sur son propre fil.
pub trait Embedder: Send {
    /// Embedding normalisé (norme L2 = 1) de `pcm` (16 kHz mono, −1..1).
    fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, VoiceError>;
}

/// Fbank Kaldi à 80 bandes : fenêtre de Povey de 25 ms, pas de 10 ms, sans remplissage des
/// bords, préaccentuation 0,97, sans bruit de dithering, échantillons ramenés à l'échelle
/// int16, log-énergies mel puis soustraction de la moyenne de chaque bande.
///
/// Rend une matrice `(trames, 80)` ; `(0, 80)` si `pcm` fait moins de 25 ms.
pub fn fbank(pcm: &[f32]) -> Array2<f32> {
    if pcm.len() < WINDOW {
        return Array2::zeros((0, MEL_BANDS));
    }
    let frames = 1 + (pcm.len() - WINDOW) / HOP;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(NFFT);
    let window = povey_window();
    let filters = mel_filters();

    let mut out = Array2::zeros((frames, MEL_BANDS));
    let mut frame = [0.0f32; WINDOW];
    let mut spectrum = vec![Complex32::new(0.0, 0.0); NFFT];
    let mut power = [0.0f32; NFFT / 2 + 1];
    for (f, mut row) in out.rows_mut().into_iter().enumerate() {
        let start = f * HOP;
        for (dst, src) in frame.iter_mut().zip(&pcm[start..start + WINDOW]) {
            *dst = src * 32768.0;
        }
        let mean = frame.iter().sum::<f32>() / WINDOW as f32;
        frame.iter_mut().for_each(|v| *v -= mean);
        for i in (1..WINDOW).rev() {
            frame[i] -= PREEMPHASIS * frame[i - 1];
        }
        frame[0] -= PREEMPHASIS * frame[0];
        for (i, bin) in spectrum.iter_mut().enumerate() {
            let v = if i < WINDOW {
                frame[i] * window[i]
            } else {
                0.0
            };
            *bin = Complex32::new(v, 0.0);
        }
        fft.process(&mut spectrum);
        for (p, c) in power.iter_mut().zip(&spectrum) {
            *p = c.norm_sqr();
        }
        for (dst, filter) in row.iter_mut().zip(&filters) {
            let energy: f32 = filter.iter().zip(&power).map(|(w, p)| w * p).sum();
            *dst = energy.max(f32::EPSILON).ln();
        }
    }
    for mut band in out.columns_mut() {
        let mean = band.sum() / frames as f32;
        band.iter_mut().for_each(|v| *v -= mean);
    }
    out
}

/// Fenêtre de Povey : Hann élevée à la puissance 0,85.
fn povey_window() -> Vec<f32> {
    (0..WINDOW)
        .map(|i| {
            let hann =
                0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (WINDOW as f32 - 1.0)).cos();
            hann.powf(0.85)
        })
        .collect()
}

/// Banc de filtres triangulaires sur l'échelle mel de Kaldi, de 20 Hz à Nyquist.
fn mel_filters() -> Vec<Vec<f32>> {
    let mel = |f: f32| 1127.0 * (1.0 + f / 700.0).ln();
    let nyquist = SAMPLE_RATE as f32 / 2.0;
    let (low, high) = (mel(LOW_FREQ), mel(nyquist));
    let delta = (high - low) / (MEL_BANDS as f32 + 1.0);
    (0..MEL_BANDS)
        .map(|m| {
            let left = low + m as f32 * delta;
            let center = left + delta;
            let right = center + delta;
            (0..=NFFT / 2)
                .map(|k| {
                    let f = mel(k as f32 * SAMPLE_RATE as f32 / NFFT as f32);
                    if f > left && f <= center {
                        (f - left) / (center - left)
                    } else if f > center && f < right {
                        (right - f) / (right - center)
                    } else {
                        0.0
                    }
                })
                .collect()
        })
        .collect()
}

/// WeSpeaker ResNet34 (VoxCeleb), export sherpa-onnx : fbank `[1, trames, 80]` → `[1, 256]`.
/// Poids sous licence CC BY 4.0 : attribution requise (voir `scripts/models.json`).
pub struct SpeakerModel {
    session: Session,
    input: String,
}

impl SpeakerModel {
    /// `init_onnx` doit avoir réussi avant.
    pub fn new(paths: &ModelPaths) -> Result<Self, VoiceError> {
        let session = session(&paths.wespeaker())?;
        let input = session
            .inputs()
            .first()
            .ok_or_else(|| VoiceError::Onnx("WeSpeaker : aucune entrée".into()))?
            .name()
            .to_string();
        Ok(Self { session, input })
    }

    /// Embedding normalisé de `pcm` ; `pcm` doit couvrir au moins une trame de 25 ms.
    pub fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        let feats = fbank(pcm);
        let frames = feats.nrows();
        if frames == 0 {
            return Err(VoiceError::Audio("clip trop court pour l'empreinte".into()));
        }
        let (data, _) = feats.into_raw_vec_and_offset();
        let onnx = |e: ort::Error| VoiceError::Onnx(e.to_string());
        let tensor = Tensor::from_array(([1usize, frames, MEL_BANDS], data)).map_err(onnx)?;
        let outputs = self
            .session
            .run(ort::inputs![self.input.as_str() => tensor])
            .map_err(onnx)?;
        let emb = outputs[0].try_extract_tensor::<f32>().map_err(onnx)?.1;
        if emb.len() != EMBEDDING_DIM {
            return Err(VoiceError::Onnx(format!(
                "WeSpeaker : embedding de {} valeurs, {EMBEDDING_DIM} attendues",
                emb.len()
            )));
        }
        normalized(emb.to_vec())
            .ok_or_else(|| VoiceError::Onnx("WeSpeaker : embedding nul ou non fini".into()))
    }
}

impl Embedder for SpeakerModel {
    fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        SpeakerModel::embed(self, pcm)
    }
}

/// Empreinte vocale du propriétaire (embedding moyen normalisé).
#[derive(Clone, PartialEq)]
pub struct Voiceprint(pub Vec<f32>);

impl fmt::Debug for Voiceprint {
    /// N'affiche jamais les valeurs (donnée biométrique).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Voiceprint(dim {})", self.0.len())
    }
}

impl Voiceprint {
    /// Octets à ranger dans le coffre : f32 petit-boutistes.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// Relit [`Voiceprint::to_bytes`] : exactement [`EMBEDDING_DIM`] valeurs finies.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VoiceError> {
        if bytes.len() != EMBEDDING_DIM * 4 {
            return Err(VoiceError::Audio(format!(
                "empreinte vocale invalide : {} octets, {} attendus",
                bytes.len(),
                EMBEDDING_DIM * 4
            )));
        }
        let values: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        if !values.iter().all(|v| v.is_finite()) {
            return Err(VoiceError::Audio(
                "empreinte vocale invalide : valeur non finie".into(),
            ));
        }
        Ok(Self(values))
    }
}

/// Enrôle le propriétaire : embeddings de fenêtres de 3 s (pas de 1,5 s), moyennés puis
/// normalisés. Exige au moins 20 s de parole, mesurée en trames au-dessus de −50 dBFS (un
/// micro refusé par macOS livre des zéros) ; sinon `Audio("enrôlement trop court")`.
pub fn enroll(model: &mut dyn Embedder, pcm: &[f32]) -> Result<Voiceprint, VoiceError> {
    let speech = pcm
        .chunks(FRAME)
        .filter(|frame| rms(frame) > FLOOR_RMS)
        .map(<[f32]>::len)
        .sum::<usize>();
    if speech < ENROLL_MIN_SPEECH {
        return Err(VoiceError::Audio("enrôlement trop court".into()));
    }
    let mut sum = vec![0.0f32; EMBEDDING_DIM];
    let mut start = 0;
    while start + ENROLL_WINDOW <= pcm.len() {
        let emb = model.embed(&pcm[start..start + ENROLL_WINDOW])?;
        if emb.len() != EMBEDDING_DIM {
            return Err(VoiceError::Onnx(format!(
                "embedding de {} valeurs, {EMBEDDING_DIM} attendues",
                emb.len()
            )));
        }
        sum.iter_mut().zip(&emb).for_each(|(s, e)| *s += e);
        start += ENROLL_HOP;
    }
    normalized(sum)
        .map(Voiceprint)
        .ok_or_else(|| VoiceError::Audio("empreinte vocale nulle".into()))
}

/// Compare `emb` à l'empreinte : `(cosinus ≥ threshold, cosinus)`. Une dimension différente,
/// un vecteur nul ou une valeur non finie donnent `(false, 0.0)` : jamais d'acceptation par
/// défaut.
pub fn verify(print: &Voiceprint, emb: &[f32], threshold: f32) -> (bool, f32) {
    if print.0.len() != emb.len() {
        return (false, 0.0);
    }
    let dot: f32 = print.0.iter().zip(emb).map(|(a, b)| a * b).sum();
    let norms = l2(&print.0) * l2(emb);
    let score = dot / norms;
    if norms == 0.0 || !score.is_finite() {
        return (false, 0.0);
    }
    (score >= threshold, score)
}

fn l2(v: &[f32]) -> f32 {
    v.iter().map(|a| a * a).sum::<f32>().sqrt()
}

/// `v / ‖v‖`, ou `None` si la norme est nulle ou non finie.
fn normalized(mut v: Vec<f32>) -> Option<Vec<f32>> {
    let norm = l2(&v);
    if norm == 0.0 || !norm.is_finite() {
        return None;
    }
    v.iter_mut().for_each(|a| *a /= norm);
    Some(v)
}
