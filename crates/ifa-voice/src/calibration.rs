//! Calibration par utilisateur, à l'enrôlement.
//!
//! Les seuils par défaut ([`ACCEPT_THRESHOLD`], [`FOLLOW_UP_FLOOR`], [`STOP_THRESHOLD`]) ont été
//! mesurés sur des voix de synthèse. Après les 30 s de parole libre qui donnent l'empreinte, le
//! propriétaire lit de 6 à 10 phrases d'essai enregistrées à part : de 4 à 6 commandes et de
//! 2 à 4 « Fa, stop ». Les seuils sont tirés de leurs scores, puis vérifiés contre des voix
//! étrangères :
//!
//! - **acceptation** : scores des commandes entières **et** des fenêtres de 1 s que le moteur
//!   juge au seuil d'acceptation (exactement les mêmes : voix de l'audio découpée en énoncés
//!   par les pauses de 256 ms, fenêtres de 1 s au pas de 0,5 s, voir [`engine`](crate::engine))
//!   ; seuil = `clamp(min(μ − 3σ, p5) − 0,05, 0,50, 0,70)`.
//!   Si la moyenne des commandes entières est à moins de 0,20 au-dessus de 0,50, la voix est trop
//!   peu distincte (micro, bruit) : l'enrôlement est à refaire ([`CalibrationError::WeakVoice`]).
//!   Les voix étrangères (commandes entières et fenêtres) doivent rester au moins 0,10 sous le
//!   seuil ; sinon il monte, et s'il dépasse alors 0,70 ou le 5e centile du propriétaire,
//!   l'enrôlement est refusé ([`CalibrationError::ThinMargin`]). Sans voix étrangère pour
//!   vérifier, le seuil ne descend jamais sous la valeur par défaut ;
//! - **plancher de la suite** (audio de 0,75 à 1 s jugé seul) : les restes finaux courts que le
//!   moteur juge au plancher, et des morceaux de 0,75 s de la voix des commandes (une suite
//!   courte), même formule, borné à `[0,40, seuil d'acceptation]`, et au moins 0,05 au-dessus des
//!   morceaux courts des voix étrangères ;
//! - **interruption** : scores des « Fa, stop », même formule, bornée à `[0,25, 0,40]`. Elle ne
//!   monte jamais au-dessus de [`STOP_THRESHOLD`] : n'importe qui peut interrompre Ifa.
//!
//! Les seuils sont rangés avec l'empreinte dans le coffre ([`VoiceProfile`]). Seuls des scores
//! (des nombres) sont journalisés, jamais l'audio ni l'empreinte.

use crate::engine::{voice_groups, window_starts, WINDOW_SAMPLES};
use crate::speaker::EMBEDDING_DIM;
use crate::{
    verify, Embedder, EnergyGate, VoiceError, Voiceprint, ACCEPT_THRESHOLD, FOLLOW_UP_FLOOR,
    FOLLOW_UP_MIN_SAMPLES, MIN_EMBED_SAMPLES, SAMPLE_RATE, STOP_THRESHOLD,
};
use std::fmt;
use std::ops::RangeInclusive;

/// Bornes du seuil d'acceptation calibré.
pub const MIN_ACCEPT: f32 = 0.50;
pub const MAX_ACCEPT: f32 = 0.70;
/// Plancher le plus bas de la suite d'un « Ifa » seul.
pub const MIN_FLOOR: f32 = 0.40;
/// Seuil d'interruption le plus bas.
pub const MIN_STOP: f32 = 0.25;
/// Marge retirée au plus bas score attendu du propriétaire.
pub const OWNER_MARGIN: f32 = 0.05;
/// Écart minimal entre le seuil d'acceptation et la meilleure voix étrangère.
pub const IMPOSTOR_MARGIN: f32 = 0.10;
/// Écart minimal entre le plancher et le meilleur morceau court d'une voix étrangère.
pub const FLOOR_IMPOSTOR_MARGIN: f32 = 0.05;
/// La moyenne des commandes entières doit dépasser [`MIN_ACCEPT`] d'au moins cela.
pub const MIN_OWNER_LEAD: f32 = 0.20;
/// Commandes d'essai attendues.
pub const COMMANDS: RangeInclusive<usize> = 4..=6;
/// « Fa, stop » d'essai attendus.
pub const STOPS: RangeInclusive<usize> = 2..=4;

/// Seuils de la voix du propriétaire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// Commande (et chaque fenêtre de 1 s d'une longue commande).
    pub accept: f32,
    /// Interruption pendant la parole d'Ifa.
    pub stop: f32,
    /// Voix jugée seule sur 0,75 à 1 s d'audio.
    pub follow_up_floor: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            accept: ACCEPT_THRESHOLD,
            stop: STOP_THRESHOLD,
            follow_up_floor: FOLLOW_UP_FLOOR,
        }
    }
}

impl Thresholds {
    /// Seuils dans leurs bornes (valeurs relues du coffre).
    pub fn is_valid(&self) -> bool {
        let finite = [self.accept, self.stop, self.follow_up_floor]
            .iter()
            .all(|v| v.is_finite());
        finite
            && (MIN_ACCEPT..=MAX_ACCEPT).contains(&self.accept)
            && (MIN_STOP..=STOP_THRESHOLD).contains(&self.stop)
            && (MIN_FLOOR..=self.accept).contains(&self.follow_up_floor)
    }
}

/// Empreinte et seuils du propriétaire, rangés ensemble dans le coffre
/// (`ifa_vault::VOICEPRINT_ENTRY`).
#[derive(Clone, PartialEq)]
pub struct VoiceProfile {
    pub print: Voiceprint,
    pub thresholds: Thresholds,
}

impl fmt::Debug for VoiceProfile {
    /// L'empreinte n'est jamais affichée.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceProfile")
            .field("print", &self.print)
            .field("thresholds", &self.thresholds)
            .finish()
    }
}

/// En-tête du profil : magie puis version.
const PROFILE_MAGIC: &[u8; 4] = b"IFVP";
const PROFILE_VERSION: u8 = 1;
const PRINT_BYTES: usize = EMBEDDING_DIM * 4;
const PROFILE_BYTES: usize = PROFILE_MAGIC.len() + 1 + 3 * 4 + PRINT_BYTES;

impl VoiceProfile {
    /// `IFVP`, version (1 octet), seuils d'acceptation, d'interruption et plancher (f32
    /// petit-boutistes), puis l'empreinte ([`Voiceprint::to_bytes`]).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(PROFILE_BYTES);
        out.extend_from_slice(PROFILE_MAGIC);
        out.push(PROFILE_VERSION);
        for v in [
            self.thresholds.accept,
            self.thresholds.stop,
            self.thresholds.follow_up_floor,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.print.to_bytes());
        out
    }

    /// Relit [`to_bytes`](Self::to_bytes). Une empreinte seule (enregistrée sans calibration)
    /// reçoit les seuils par défaut ; des seuils hors bornes sont refusés.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VoiceError> {
        if bytes.len() == PRINT_BYTES {
            return Ok(Self {
                print: Voiceprint::from_bytes(bytes)?,
                thresholds: Thresholds::default(),
            });
        }
        let invalid = |why: &str| VoiceError::Audio(format!("profil vocal invalide : {why}"));
        if bytes.len() != PROFILE_BYTES || &bytes[..4] != PROFILE_MAGIC {
            return Err(invalid("format inconnu"));
        }
        if bytes[4] != PROFILE_VERSION {
            return Err(invalid("version inconnue"));
        }
        let f = |i: usize| {
            let at = 5 + 4 * i;
            f32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let thresholds = Thresholds {
            accept: f(0),
            stop: f(1),
            follow_up_floor: f(2),
        };
        if !thresholds.is_valid() {
            return Err(invalid("seuils hors bornes"));
        }
        Ok(Self {
            print: Voiceprint::from_bytes(&bytes[17..])?,
            thresholds,
        })
    }
}

/// Phrases d'essai enregistrées après la parole libre (16 kHz mono), et voix étrangères.
#[derive(Debug, Clone, Default)]
pub struct CalibrationInput {
    /// Commandes du propriétaire (« Ifa, quelle heure est-il ? »…), une par segment.
    pub commands: Vec<Vec<f32>>,
    /// « Fa, stop » du propriétaire.
    pub stops: Vec<Vec<f32>>,
    /// Commandes d'autres voix, dites de la même façon.
    pub impostors: Vec<Vec<f32>>,
    /// Seuil de voisement du micro ([`EnergyGate::voiced_threshold`] après la capture) : celui
    /// avec lequel le moteur découpera la voix. 0 : plancher par défaut.
    pub voiced_threshold: f32,
}

/// Résumé chiffré de la calibration (journalisable : aucun audio, aucune empreinte).
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationReport {
    /// Moyenne et minimum des commandes entières.
    pub command_mean: f32,
    pub command_min: f32,
    /// Fenêtres de 1 s jugées, et la plus basse.
    pub windows: usize,
    pub window_min: Option<f32>,
    /// Morceaux de 0,75 s jugés, et le plus bas.
    pub short_chunks: usize,
    pub short_min: Option<f32>,
    pub stop_min: f32,
    /// Meilleur score d'une voix étrangère (commande entière ou fenêtre), 0 sans voix étrangère.
    pub max_impostor: f32,
    pub max_impostor_short: f32,
}

/// Résultat d'une calibration réussie.
#[derive(Debug, Clone, PartialEq)]
pub struct Calibration {
    pub thresholds: Thresholds,
    pub report: CalibrationReport,
}

/// Échec de la calibration : la plupart demandent de refaire l'enrôlement.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CalibrationError {
    #[error("{commands} commandes et {stops} « stop » reçus (4 à 6 et 2 à 4 attendus)")]
    PhraseCount { commands: usize, stops: usize },
    /// Phrase `index` (commandes puis « stop », dans l'ordre) trop courte pour un embedding.
    #[error("phrase {index} trop courte")]
    TooShort { index: usize },
    #[error("voix trop peu distincte (moyenne {mean:.2}) : recommencer dans un endroit calme")]
    WeakVoice { mean: f32 },
    #[error("marge trop mince entre votre voix et d'autres voix (seuil {accept:.2}, autre voix {impostor:.2})")]
    ThinMargin { accept: f32, impostor: f32 },
    #[error(transparent)]
    Voice(#[from] VoiceError),
}

/// `min(μ − 3σ, p5) − 0,05` (σ de population, p5 interpolé entre rangs) ; `None` sans score.
pub fn owner_threshold(scores: &[f32]) -> Option<f32> {
    if scores.is_empty() {
        return None;
    }
    let n = scores.len() as f32;
    let mean = scores.iter().sum::<f32>() / n;
    let var = scores.iter().map(|s| (s - mean).powi(2)).sum::<f32>() / n;
    let low = (mean - 3.0 * var.sqrt()).min(percentile(scores, 0.05));
    Some(low - OWNER_MARGIN)
}

/// Centile `q` (0..1) interpolé linéairement entre les rangs (méthode « type 7 »).
fn percentile(scores: &[f32], q: f32) -> f32 {
    let mut sorted = scores.to_vec();
    sorted.sort_by(f32::total_cmp);
    let rank = q * (sorted.len() - 1) as f32;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    sorted[lo] + (sorted[hi] - sorted[lo]) * (rank - lo as f32)
}

/// Pas des morceaux de 0,75 s (plancher).
const SHORT_HOP_SAMPLES: usize = SAMPLE_RATE as usize / 4;

/// Scores d'un clip tel que le moteur le jugerait : entier, fenêtres de 1 s de sa voix (seuil
/// d'acceptation), restes courts et morceaux de 0,75 s (plancher).
struct ClipScores {
    whole: f32,
    windows: Vec<f32>,
    short: Vec<f32>,
    /// Le moteur refuserait ce clip faute de voix à juger (moins de 1 s de voix).
    unjudged: bool,
}

fn score(model: &mut dyn Embedder, print: &Voiceprint, pcm: &[f32]) -> Result<f32, VoiceError> {
    let emb = model.embed(pcm)?;
    Ok(verify(print, &emb, 0.0).1)
}

fn short_len() -> usize {
    FOLLOW_UP_MIN_SAMPLES.max(MIN_EMBED_SAMPLES)
}

/// Débuts des morceaux de 0,75 s d'une voix de `len` échantillons, le dernier calé sur la fin.
fn short_starts(len: usize) -> Vec<usize> {
    let size = short_len();
    if len < size {
        return Vec::new();
    }
    let last = len - size;
    let mut starts: Vec<usize> = (0..=last).step_by(SHORT_HOP_SAMPLES).collect();
    if starts.last() != Some(&last) {
        starts.push(last);
    }
    starts
}

fn clip_scores(
    model: &mut dyn Embedder,
    print: &Voiceprint,
    pcm: &[f32],
    floor: f32,
) -> Result<ClipScores, VoiceError> {
    let whole = score(model, print, pcm)?;
    let mut scored = ClipScores {
        whole,
        windows: Vec::new(),
        short: Vec::new(),
        unjudged: false,
    };
    // Sous 1 s d'audio, le moteur juge le clip entier au plancher.
    if pcm.len() < WINDOW_SAMPLES {
        if pcm.len() >= short_len() {
            scored.short.push(whole);
        }
        return Ok(scored);
    }
    let groups = voice_groups(pcm, floor);
    scored.unjudged = groups.first().is_none_or(|g| g.len() < WINDOW_SAMPLES);
    for group in &groups {
        if group.len() < WINDOW_SAMPLES {
            if group.len() >= short_len() {
                scored.short.push(score(model, print, group)?);
            }
            continue;
        }
        for start in window_starts(group.len()) {
            let window = &group[start..start + WINDOW_SAMPLES];
            scored.windows.push(score(model, print, window)?);
        }
        for start in short_starts(group.len()) {
            let chunk = &group[start..start + short_len()];
            scored.short.push(score(model, print, chunk)?);
        }
    }
    Ok(scored)
}

fn max_of(scores: impl Iterator<Item = f32>) -> f32 {
    scores.fold(0.0, f32::max)
}

fn min_of(scores: &[f32]) -> Option<f32> {
    scores.iter().copied().reduce(f32::min)
}

/// Calibre les seuils de `print` sur les phrases d'essai (voir le module).
pub fn calibrate(
    model: &mut dyn Embedder,
    print: &Voiceprint,
    input: &CalibrationInput,
) -> Result<Calibration, CalibrationError> {
    let (commands, stops) = (input.commands.len(), input.stops.len());
    if !COMMANDS.contains(&commands) || !STOPS.contains(&stops) {
        return Err(CalibrationError::PhraseCount { commands, stops });
    }
    if let Some(index) = input
        .commands
        .iter()
        .chain(&input.stops)
        .position(|pcm| pcm.len() < MIN_EMBED_SAMPLES)
    {
        return Err(CalibrationError::TooShort { index });
    }

    let floor = if input.voiced_threshold > 0.0 {
        input.voiced_threshold
    } else {
        EnergyGate::new().voiced_threshold()
    };
    let mut whole = Vec::new();
    let mut windows = Vec::new();
    let mut short = Vec::new();
    for (index, pcm) in input.commands.iter().enumerate() {
        let s = clip_scores(model, print, pcm, floor)?;
        if s.unjudged {
            return Err(CalibrationError::TooShort { index });
        }
        whole.push(s.whole);
        windows.extend(s.windows);
        short.extend(s.short);
    }
    let command_mean = whole.iter().sum::<f32>() / whole.len() as f32;
    if command_mean - MIN_ACCEPT < MIN_OWNER_LEAD {
        return Err(CalibrationError::WeakVoice { mean: command_mean });
    }
    let population: Vec<f32> = whole.iter().chain(&windows).copied().collect();
    let owner_low = percentile(&population, 0.05);
    let mut accept = owner_threshold(&population)
        .unwrap_or(ACCEPT_THRESHOLD)
        .clamp(MIN_ACCEPT, MAX_ACCEPT);

    let mut impostor_scores = Vec::new();
    let mut impostor_short = Vec::new();
    for pcm in input
        .impostors
        .iter()
        .filter(|p| p.len() >= MIN_EMBED_SAMPLES)
    {
        let s = clip_scores(model, print, pcm, floor)?;
        // Sans voix à juger, le moteur refuserait ce clip de toute façon.
        if s.unjudged {
            continue;
        }
        impostor_scores.push(s.whole);
        impostor_scores.extend(s.windows);
        impostor_short.extend(s.short);
    }
    let max_impostor = max_of(impostor_scores.iter().copied());
    let max_impostor_short = max_of(impostor_short.iter().copied());
    if impostor_scores.is_empty() {
        accept = accept.max(ACCEPT_THRESHOLD);
    } else if accept - max_impostor < IMPOSTOR_MARGIN {
        accept = max_impostor + IMPOSTOR_MARGIN;
        if accept > MAX_ACCEPT || accept > owner_low {
            return Err(CalibrationError::ThinMargin {
                accept,
                impostor: max_impostor,
            });
        }
    }

    let mut floor = owner_threshold(&short)
        .unwrap_or(FOLLOW_UP_FLOOR)
        .clamp(MIN_FLOOR, accept);
    if !impostor_short.is_empty() && floor - max_impostor_short < FLOOR_IMPOSTOR_MARGIN {
        floor = (max_impostor_short + FLOOR_IMPOSTOR_MARGIN).min(accept);
    }
    if impostor_short.is_empty() {
        floor = floor.max(FOLLOW_UP_FLOOR.min(accept));
    }

    let mut stop_scores = Vec::with_capacity(stops);
    for pcm in &input.stops {
        stop_scores.push(score(model, print, pcm)?);
    }
    let stop = owner_threshold(&stop_scores)
        .unwrap_or(STOP_THRESHOLD)
        .clamp(MIN_STOP, STOP_THRESHOLD);

    Ok(Calibration {
        thresholds: Thresholds {
            accept,
            stop,
            follow_up_floor: floor,
        },
        report: CalibrationReport {
            command_mean,
            command_min: min_of(&whole).unwrap_or(0.0),
            windows: windows.len(),
            window_min: min_of(&windows),
            short_chunks: short.len(),
            short_min: min_of(&short),
            stop_min: min_of(&stop_scores).unwrap_or(0.0),
            max_impostor,
            max_impostor_short,
        },
    })
}
