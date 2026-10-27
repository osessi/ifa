//! Empreinte vocale : fbank Kaldi (Rust), embedding WeSpeaker ResNet34 (ONNX), cosinus.
//!
//! L'empreinte du propriétaire est la moyenne normalisée des embeddings de fenêtres de 3 s
//! (pas de 1,5 s, voisées à 50 % au moins) d'un enregistrement d'au moins 20 s de parole. Elle
//! se range dans le coffre du système (`ifa_vault::VOICEPRINT_ENTRY`, avec ses seuils calibrés :
//! [`VoiceProfile`](crate::VoiceProfile)), jamais dans la base ni sur disque en clair. Ses valeurs ne
//! doivent jamais être journalisées : son `Debug` n'affiche que la dimension.

use crate::gate::{rms, FLOOR_RMS};
use crate::onnx::session_from_bytes;
use crate::{verify_pinned, ModelPaths, VoiceError, FRAME, SAMPLE_RATE};
use ndarray::Array2;
use ort::session::Session;
use ort::value::Tensor;
use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;
use std::fmt;

/// Seuil de cosinus par défaut pour accepter une commande du propriétaire. Sur les fixtures,
/// des segments de 1,5 s donnent au moins 0,76 pour le propriétaire et jusqu'à 0,51 pour une
/// autre voix : 0,60 laisse une marge des deux côtés. Valeur de départ seulement : la
/// calibration par utilisateur (tâche 10) la règle entre 0,50 et 0,70 selon son micro.
pub const ACCEPT_THRESHOLD: f32 = 0.60;
/// Seuil de l'interruption (« Fa, stop ») : **n'importe qui peut interrompre la parole
/// d'Ifa**, ce seuil ne vérifie pas le locuteur. Sur les fixtures, des morceaux de 1,5 s d'une
/// autre voix montent jusqu'à 0,51 ; il écarte seulement ce qui ne ressemble à aucune voix.
pub const STOP_THRESHOLD: f32 = 0.40;
/// Parole minimale d'un segment pour l'accepter comme commande du propriétaire (appliqué par
/// le moteur, tâche 9, via [`verify_segment`]) : en dessous, l'embedding est trop peu fiable.
///
/// Mesuré au seuil de 0,60 sur des morceaux bruts des fixtures (silences compris, donc moins
/// de parole que leur durée) : min du propriétaire / max d'une autre voix 0,647 / 0,445 à 1 s,
/// 0,749 / 0,465 à 1,25 s, 0,759 / 0,513 à 1,5 s. Les commandes des fixtures sont voisées à
/// ~70 % : 1 s de parole correspond à ~1,4 s d'audio, où les deux côtés restent à plus de
/// 0,08 du seuil. 1,5 s refuserait des commandes courtes du propriétaire (« Ifa, quelle heure
/// est-il ? » : 1,34 s de parole selon le VAD).
pub const MIN_ACCEPT_MS: u64 = 1000;
/// Seuil d'une voix jugée seule sur un audio court, de [`FOLLOW_UP_MIN_SAMPLES`] (0,75 s) à
/// 1 s : suite d'un « Ifa » seul, ou commande d'un long segment (au-delà de 1 s, le seuil
/// d'acceptation s'applique). Le moteur choisit le seuil selon la durée de l'audio, pas selon
/// sa parole.
///
/// Mesuré sur des morceaux bruts des fixtures (silences compris) : propriétaire min / autre max
/// 0,544 / 0,432 à 0,75 s, 0,647 / 0,445 à 1 s (puis 0,749 / 0,465 à 1,25 s, 0,759 / 0,513 à
/// 1,5 s, 0,808 / 0,472 à 1,75 s, séparés par le seuil d'acceptation de 0,60). 0,49 est au
/// milieu de l'écart à 0,75 s (marge d'environ 0,05 de chaque côté). Sous
/// [`FOLLOW_UP_MIN_SAMPLES`] les deux voix se chevauchent : l'audio est refusé.
pub const FOLLOW_UP_FLOOR: f32 = 0.49;
/// Threshold of each 1 s window of a command's voice (the per-window check that keeps another
/// voice from dictating the end of a one-breath command). A 1 s embedding scores well below the
/// whole segment for a real voice: on a real device most of the owner's refused windows scored
/// 0.57-0.58 while the whole segment scored 0.71-0.81, so judging windows at
/// [`ACCEPT_THRESHOLD`] refused the owner. Highest window of another voice measured on the
/// fixtures (synthetic voices, `tests/engine.rs`): 0.503, a chopped other voice after the
/// owner's « Ifa, ouvre mes »; one-breath and quieter mixes 0.31-0.375. 0.56 keeps a 0.05
/// margin above them; the owner's real windows pass by only 0.01-0.02 (a thin margin, owner
/// side).
pub const WINDOW_THRESHOLD: f32 = 0.56;
/// Durée minimale (0,75 s) de la suite d'un « Ifa » seul pour juger sa voix ; un segment du
/// VAD dure au moins ~0,8 s (pré-roll, 250 ms de parole, 250 ms de silence).
pub const FOLLOW_UP_MIN_SAMPLES: usize = 3 * SAMPLE_RATE as usize / 4;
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

/// Trames de fbank minimales pour un embedding : 0,5 s (en dessous, WeSpeaker sort des
/// valeurs nulles ou non finies).
const MIN_FRAMES: usize = 50;

/// Échantillons minimaux d'un clip pour [`SpeakerModel::embed`] (50 trames de fbank, ≈ 0,5 s) :
/// en dessous, `embed` refuse le clip (`Audio`).
pub const MIN_EMBED_SAMPLES: usize = WINDOW + (MIN_FRAMES - 1) * HOP;
/// Fenêtres d'enrôlement : 3 s, pas de 1,5 s.
const ENROLL_WINDOW: usize = 3 * SAMPLE_RATE as usize;
const ENROLL_HOP: usize = ENROLL_WINDOW / 2;
/// Parole minimale pour enrôler : 20 s.
const ENROLL_MIN_SPEECH: usize = 20 * SAMPLE_RATE as usize;
/// Une fenêtre d'enrôlement n'est retenue que si la moitié au moins de ses trames est voisée.
const ENROLL_MIN_VOICED_RATIO: f32 = 0.5;
/// Fenêtres voisées minimales pour enrôler (≈ 13,5 s de parole au pas de 1,5 s).
const ENROLL_MIN_WINDOWS: usize = 8;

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

/// Fbank d'un clip à embarquer : refuse moins de [`MIN_FRAMES`] trames.
fn features(pcm: &[f32]) -> Result<Array2<f32>, VoiceError> {
    let feats = fbank(pcm);
    if feats.nrows() < MIN_FRAMES {
        return Err(VoiceError::Audio("clip trop court pour l'empreinte".into()));
    }
    Ok(feats)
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
        let session = session_from_bytes(&verify_pinned(&paths.wespeaker())?)?;
        let input = session
            .inputs()
            .first()
            .ok_or_else(|| VoiceError::Onnx("WeSpeaker : aucune entrée".into()))?
            .name()
            .to_string();
        Ok(Self { session, input })
    }

    /// Embedding normalisé de `pcm`, qui doit couvrir au moins 50 trames (≈ 0,5 s) ; sinon
    /// `Audio`, sans appeler le modèle.
    pub fn embed(&mut self, pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
        let feats = features(pcm)?;
        let frames = feats.nrows();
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

/// Empreinte vocale du propriétaire (embedding moyen normalisé). Le contenu est privé pour
/// que rien ne l'affiche par mégarde : `Debug` n'en montre que la dimension.
#[derive(Clone, PartialEq)]
pub struct Voiceprint(Vec<f32>);

impl fmt::Debug for Voiceprint {
    /// N'affiche jamais les valeurs (donnée biométrique).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Voiceprint(dim {})", self.0.len())
    }
}

impl Voiceprint {
    /// Empreinte à partir de ses valeurs (aucune vérification : voir [`verify`]).
    pub fn from_vec(values: Vec<f32>) -> Self {
        Self(values)
    }

    /// Valeurs de l'empreinte. Ne jamais les journaliser.
    pub fn as_slice(&self) -> &[f32] {
        &self.0
    }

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
/// normalisés. La parole est mesurée en trames au-dessus de −50 dBFS (un micro refusé par
/// macOS livre des zéros). Seules les fenêtres voisées à 50 % au moins sont retenues, pour que
/// les silences ne diluent pas l'empreinte. Exige 20 s de parole et 8 fenêtres voisées ;
/// sinon `Audio("enrôlement trop court")`, sans calculer d'embedding.
pub fn enroll(model: &mut dyn Embedder, pcm: &[f32]) -> Result<Voiceprint, VoiceError> {
    let speech = pcm
        .chunks(FRAME)
        .filter(|frame| is_voiced(frame))
        .map(<[f32]>::len)
        .sum::<usize>();
    let windows: Vec<&[f32]> = (0..)
        .map(|i| i * ENROLL_HOP)
        .take_while(|start| start + ENROLL_WINDOW <= pcm.len())
        .map(|start| &pcm[start..start + ENROLL_WINDOW])
        .filter(|window| voiced_ratio(window) >= ENROLL_MIN_VOICED_RATIO)
        .collect();
    if speech < ENROLL_MIN_SPEECH || windows.len() < ENROLL_MIN_WINDOWS {
        return Err(VoiceError::Audio("enrôlement trop court".into()));
    }
    let mut sum = vec![0.0f32; EMBEDDING_DIM];
    for window in windows {
        let emb = model.embed(window)?;
        if emb.len() != EMBEDDING_DIM {
            return Err(VoiceError::Onnx(format!(
                "embedding de {} valeurs, {EMBEDDING_DIM} attendues",
                emb.len()
            )));
        }
        sum.iter_mut().zip(&emb).for_each(|(s, e)| *s += e);
    }
    normalized(sum)
        .map(Voiceprint)
        .ok_or_else(|| VoiceError::Audio("empreinte vocale nulle".into()))
}

fn is_voiced(frame: &[f32]) -> bool {
    rms(frame) > FLOOR_RMS
}

/// Part des trames de [`FRAME`] échantillons au-dessus de −50 dBFS.
fn voiced_ratio(pcm: &[f32]) -> f32 {
    let frames = pcm.chunks(FRAME);
    let total = frames.len();
    let voiced = frames.filter(|frame| is_voiced(frame)).count();
    voiced as f32 / total.max(1) as f32
}

/// Compare `emb` à l'empreinte : `(cosinus ≥ threshold, cosinus)`. Une dimension différente,
/// un vecteur nul ou une valeur non finie donnent `(false, 0.0)` : jamais d'acceptation par
/// défaut.
pub fn verify(print: &Voiceprint, emb: &[f32], threshold: f32) -> (bool, f32) {
    if print.0.len() != emb.len() {
        return (false, 0.0);
    }
    let norms = l2(&print.0) * l2(emb);
    if norms == 0.0 || !norms.is_finite() {
        return (false, 0.0);
    }
    let dot: f32 = print.0.iter().zip(emb).map(|(a, b)| a * b).sum();
    let score = dot / norms;
    if !score.is_finite() {
        return (false, 0.0);
    }
    (score >= threshold, score)
}

/// [`verify`] pour un segment de parole : refusé (score quand même rendu) s'il contient
/// moins de [`MIN_ACCEPT_MS`] de parole (`Segment::speech_ms`).
pub fn verify_segment(
    print: &Voiceprint,
    emb: &[f32],
    speech_ms: u64,
    threshold: f32,
) -> (bool, f32) {
    let (ok, score) = verify(print, emb, threshold);
    (ok && speech_ms >= MIN_ACCEPT_MS, score)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_need_50_frames() {
        // 50 trames = 400 + 49 × 160 échantillons.
        let min = MIN_EMBED_SAMPLES;
        assert_eq!(min, 8_240);
        for len in [0, 1_600, min - 1] {
            assert!(
                matches!(features(&vec![0.1; len]), Err(VoiceError::Audio(_))),
                "{len}"
            );
        }
        assert_eq!(features(&vec![0.1; min]).unwrap().nrows(), MIN_FRAMES);
    }
}
