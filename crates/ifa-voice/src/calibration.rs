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
//!   ; seuil = `clamp(min(μ − 3σ, p5) − 0,05, 0,60, 0,70)` : la calibration ne peut que
//!   **monter** le seuil par défaut (0,60), jamais le baisser.
//!   Si la moyenne des commandes entières est à moins de 0,20 au-dessus de 0,50, la voix est trop
//!   peu distincte (micro, bruit) : l'enrôlement est à refaire ([`CalibrationError::WeakVoice`]).
//!   Voix étrangères : commandes entières et fenêtres des voix de synthèse installées, et
//!   **mélanges d'un souffle** (début d'une phrase du propriétaire enchaîné sur la commande d'une
//!   autre voix, jugés par leur plus basse fenêtre comme le fait le moteur,
//!   [`one_breath_mixes`]). Si la plus basse fenêtre du propriétaire n'est pas au moins
//!   [`MIN_SEPARATION`] au-dessus de la meilleure voix étrangère, l'enrôlement est refusé. Les
//!   voix étrangères doivent rester au moins 0,10 sous le seuil ; sinon il monte, et s'il
//!   dépasse alors 0,70 ou le 5e centile du propriétaire, l'enrôlement est refusé
//!   ([`CalibrationError::ThinMargin`]) ;
//! - **fenêtres** (each 1 s window of a command's voice, judged after the whole command): the
//!   default [`WINDOW_THRESHOLD`] (also its lowest value, [`MIN_WINDOW`]), raised to stay
//!   [`FLOOR_IMPOSTOR_MARGIN`] above other voices' windows and the mixes' lowest windows;
//!   raised above the acceptance threshold or the owner's 5th percentile window, the
//!   enrollment is refused ([`CalibrationError::ThinMargin`]). The owner's windows never move
//!   it: recorded in the same sitting as the voiceprint, they score higher than later days;
//! - **plancher de la suite** (audio de 0,75 à 1 s jugé seul) : les restes finaux courts que le
//!   moteur juge au plancher, et des morceaux de 0,75 s de la voix des commandes (une suite
//!   courte), même formule, borné à `[0,49, seuil d'acceptation]` (jamais sous la valeur par
//!   défaut), et au moins 0,05 au-dessus des
//!   morceaux courts des voix étrangères ;
//! - **interruption** : scores des « Fa, stop », même formule, bornée à `[0,25, 0,40]`. Elle ne
//!   monte jamais au-dessus de [`STOP_THRESHOLD`] : n'importe qui peut interrompre Ifa.
//!
//! Les seuils sont rangés avec l'empreinte dans le coffre ([`VoiceProfile`]). Seuls des scores
//! (des nombres) sont journalisés, jamais l'audio ni l'empreinte.

use crate::engine::{voice_groups, WINDOW_SAMPLES};
use crate::speaker::EMBEDDING_DIM;
use crate::wake_verifier::{WakeVerifier, VERIFIER_DIM};
use crate::{
    verify, Embedder, EnergyGate, VoiceError, Voiceprint, ACCEPT_THRESHOLD, FOLLOW_UP_FLOOR,
    FOLLOW_UP_MIN_SAMPLES, FRAME, MIN_EMBED_SAMPLES, SAMPLE_RATE, STOP_THRESHOLD, WINDOW_THRESHOLD,
};
use std::fmt;
use std::ops::RangeInclusive;

/// Bornes du seuil d'acceptation calibré : la calibration ne peut que **monter** le seuil par
/// défaut ([`ACCEPT_THRESHOLD`]), jamais le baisser.
pub const MIN_ACCEPT: f32 = ACCEPT_THRESHOLD;
pub const MAX_ACCEPT: f32 = 0.70;
/// Plancher le plus bas de la suite d'un « Ifa » seul : jamais sous la valeur par défaut.
pub const MIN_FLOOR: f32 = FOLLOW_UP_FLOOR;
/// Référence du contrôle de voix trop peu distincte (règle de calibration : μ − 0,50 ≥ 0,20).
pub const WEAK_VOICE_BASE: f32 = 0.50;
/// Écart minimal entre la plus basse fenêtre du propriétaire et la meilleure voix étrangère
/// (mélanges d'un souffle compris) ; en dessous, l'enrôlement est refusé.
pub const MIN_SEPARATION: f32 = 0.02;
/// Débuts du propriétaire dans les mélanges d'un souffle : « Ifa, » (≈ 0,86 s) et « Ifa, ouvre
/// mes » (≈ 1,44 s), mesurés sur les fixtures.
pub const MIX_OWNER_SAMPLES: [usize; 2] = [27 * FRAME, 45 * FRAME];
/// Lowest window threshold, the default: 0.05 over the best window of another voice on the
/// fixtures (0.503). Calibration never lowers it.
pub const MIN_WINDOW: f32 = WINDOW_THRESHOLD;
/// Seuil d'interruption le plus bas.
pub const MIN_STOP: f32 = 0.25;
/// Marge retirée au plus bas score attendu du propriétaire.
pub const OWNER_MARGIN: f32 = 0.05;
/// Écart minimal entre le seuil d'acceptation et la meilleure voix étrangère.
pub const IMPOSTOR_MARGIN: f32 = 0.10;
/// Écart minimal entre le plancher et le meilleur morceau court d'une voix étrangère.
pub const FLOOR_IMPOSTOR_MARGIN: f32 = 0.05;
/// La moyenne des commandes entières doit dépasser [`WEAK_VOICE_BASE`] d'au moins cela.
pub const MIN_OWNER_LEAD: f32 = 0.20;
/// Commandes d'essai attendues.
pub const COMMANDS: RangeInclusive<usize> = 4..=6;
/// « Fa, stop » d'essai attendus.
pub const STOPS: RangeInclusive<usize> = 2..=4;

/// Seuils de la voix du propriétaire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// Commande entière.
    pub accept: f32,
    /// Each 1 s window of a command's voice (judged after the whole command passed).
    pub window: f32,
    /// Interruption pendant la parole d'Ifa.
    pub stop: f32,
    /// Voix jugée seule sur 0,75 à 1 s d'audio.
    pub follow_up_floor: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            accept: ACCEPT_THRESHOLD,
            window: WINDOW_THRESHOLD,
            stop: STOP_THRESHOLD,
            follow_up_floor: FOLLOW_UP_FLOOR,
        }
    }
}

impl Thresholds {
    /// Seuils dans leurs bornes (valeurs relues du coffre).
    pub fn is_valid(&self) -> bool {
        let finite = [self.accept, self.window, self.stop, self.follow_up_floor]
            .iter()
            .all(|v| v.is_finite());
        finite
            && (MIN_ACCEPT..=MAX_ACCEPT).contains(&self.accept)
            && (MIN_WINDOW..=self.accept).contains(&self.window)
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
    /// Owner's « Ifa » verifier, learned when the step 2b models were there at enrollment.
    pub wake_verifier: Option<WakeVerifier>,
}

impl fmt::Debug for VoiceProfile {
    /// L'empreinte n'est jamais affichée.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceProfile")
            .field("print", &self.print)
            .field("thresholds", &self.thresholds)
            .field("wake_verifier", &self.wake_verifier.is_some())
            .finish()
    }
}

/// En-tête du profil : magie puis version.
const PROFILE_MAGIC: &[u8; 4] = b"IFVP";
const PROFILE_VERSION: u8 = 1;
/// Version 1 followed by the wake verifier.
const PROFILE_VERSION_VERIFIER: u8 = 2;
/// Versions 1 and 2 with the window threshold after the follow-up floor.
const PROFILE_VERSION_WINDOW: u8 = 3;
const PROFILE_VERSION_WINDOW_VERIFIER: u8 = 4;
const PRINT_BYTES: usize = EMBEDDING_DIM * 4;
const PROFILE_BYTES: usize = PROFILE_MAGIC.len() + 1 + 3 * 4 + PRINT_BYTES;
/// Profile of version 3 (version 1 and the window threshold).
const PROFILE_WINDOW_BYTES: usize = PROFILE_BYTES + 4;
const VERIFIER_BYTES: usize = (VERIFIER_DIM + 2) * 4;

impl VoiceProfile {
    /// `IFVP`, version (1 octet), seuils d'acceptation, d'interruption, plancher et fenêtres
    /// (f32 petit-boutistes), puis l'empreinte ([`Voiceprint::to_bytes`]) : version 3. With a
    /// wake verifier: version 4, then its weights, bias and threshold (f32 little-endian).
    /// Versions 1 and 2 (no window threshold) are still read.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(PROFILE_WINDOW_BYTES + VERIFIER_BYTES);
        out.extend_from_slice(PROFILE_MAGIC);
        out.push(match self.wake_verifier {
            Some(_) => PROFILE_VERSION_WINDOW_VERIFIER,
            None => PROFILE_VERSION_WINDOW,
        });
        for v in [
            self.thresholds.accept,
            self.thresholds.stop,
            self.thresholds.follow_up_floor,
            self.thresholds.window,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.print.to_bytes());
        if let Some(v) = &self.wake_verifier {
            for x in v.weights.iter().chain([&v.bias, &v.threshold]) {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        out
    }

    /// Relit [`to_bytes`](Self::to_bytes). Une empreinte seule (enregistrée sans calibration)
    /// reçoit les seuils par défaut ; des seuils hors bornes sont refusés.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VoiceError> {
        if bytes.len() == PRINT_BYTES {
            return Ok(Self {
                print: Voiceprint::from_bytes(bytes)?,
                thresholds: Thresholds::default(),
                wake_verifier: None,
            });
        }
        let invalid = |why: &str| VoiceError::Audio(format!("profil vocal invalide : {why}"));
        if bytes.len() < PROFILE_BYTES || &bytes[..4] != PROFILE_MAGIC {
            return Err(invalid("format inconnu"));
        }
        let version = bytes[4];
        let (base, verifier) = match version {
            PROFILE_VERSION => (PROFILE_BYTES, false),
            PROFILE_VERSION_VERIFIER => (PROFILE_BYTES, true),
            PROFILE_VERSION_WINDOW => (PROFILE_WINDOW_BYTES, false),
            PROFILE_VERSION_WINDOW_VERIFIER => (PROFILE_WINDOW_BYTES, true),
            _ => return Err(invalid("version inconnue")),
        };
        let expected = base + if verifier { VERIFIER_BYTES } else { 0 };
        if bytes.len() != expected {
            return Err(invalid("format inconnu"));
        }
        let at = |at: usize| {
            f32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let f = |i: usize| at(5 + 4 * i);
        let has_window = base == PROFILE_WINDOW_BYTES;
        let thresholds = Thresholds {
            accept: f(0),
            stop: f(1),
            follow_up_floor: f(2),
            // A profile from before the window threshold: what its calibration guaranteed. Its
            // acceptance threshold stayed IMPOSTOR_MARGIN above the other voices' windows.
            window: if has_window {
                f(3)
            } else {
                old_profile_window(f(0))
            },
        };
        if !thresholds.is_valid() {
            return Err(invalid("seuils hors bornes"));
        }
        let print_at = base - PRINT_BYTES;
        let wake_verifier = match verifier {
            true => {
                let v: Vec<f32> = (0..VERIFIER_DIM + 2).map(|i| at(base + 4 * i)).collect();
                let verifier = WakeVerifier {
                    weights: v[..VERIFIER_DIM].to_vec(),
                    bias: v[VERIFIER_DIM],
                    threshold: v[VERIFIER_DIM + 1],
                };
                if !verifier.is_valid() {
                    return Err(invalid("vérificateur d'éveil hors bornes"));
                }
                Some(verifier)
            }
            false => None,
        };
        Ok(Self {
            print: Voiceprint::from_bytes(&bytes[print_at..base])?,
            thresholds,
            wake_verifier,
        })
    }
}

/// Window threshold of a profile stored before it existed (versions 1 and 2): the default, or
/// [`FLOOR_IMPOSTOR_MARGIN`] above the other voices' windows its acceptance threshold `accept`
/// was raised over (`accept − IMPOSTOR_MARGIN`), never above `accept`.
fn old_profile_window(accept: f32) -> f32 {
    WINDOW_THRESHOLD
        .max(accept - IMPOSTOR_MARGIN + FLOOR_IMPOSTOR_MARGIN)
        .min(accept)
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
    /// Mélanges d'un souffle : début d'une phrase du propriétaire enchaîné sans pause sur la
    /// commande d'une autre voix ([`one_breath_mixes`]). Le moteur les juge par leur plus basse
    /// fenêtre : c'est ce score qui compte comme voix étrangère.
    pub mixes: Vec<Vec<f32>>,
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
    /// Best 1 s window of another voice, mixes' lowest windows included (0 without any).
    pub max_impostor_window: f32,
    /// Plus haute des plus basses fenêtres des mélanges d'un souffle (0 sans mélange).
    pub max_mix: f32,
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
    #[error("marge trop mince entre votre voix et d'autres voix sur 1 s (seuil des fenêtres {window:.2}, autre voix {impostor:.2})")]
    ThinWindowMargin { window: f32, impostor: f32 },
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
    /// Ce que le moteur juge au plancher : clip de moins de 1 s, voix de moins de 1 s en tout,
    /// ou reste final court.
    trailing: Vec<f32>,
    /// Morceaux de 0,75 s de la voix (une suite courte possible), pour le plancher.
    chunks: Vec<f32>,
    /// Le moteur refuserait ce clip faute de voix à juger (moins de 0,75 s de voix).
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
        trailing: Vec::new(),
        chunks: Vec::new(),
        unjudged: false,
    };
    // Sous 1 s d'audio, le moteur juge le clip entier au plancher.
    if pcm.len() < WINDOW_SAMPLES {
        if pcm.len() >= short_len() {
            scored.trailing.push(whole);
        }
        return Ok(scored);
    }
    let groups = voice_groups(pcm, floor);
    // Moins de 1 s de voix : jugée entière au plancher dès 0,75 s, refusée en dessous.
    scored.unjudged = groups.first().is_none_or(|g| g.pcm.len() < short_len());
    for group in &groups {
        if group.pcm.len() < WINDOW_SAMPLES {
            if group.pcm.len() >= short_len() {
                scored.trailing.push(score(model, print, &group.pcm)?);
            }
            continue;
        }
        for start in group.window_starts() {
            let window = &group.pcm[start..start + WINDOW_SAMPLES];
            scored.windows.push(score(model, print, window)?);
        }
        for start in short_starts(group.pcm.len()) {
            let chunk = &group.pcm[start..start + short_len()];
            scored.chunks.push(score(model, print, chunk)?);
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

/// Mélanges d'un souffle pour la calibration : pour chaque voix étrangère, le début de la
/// première commande du propriétaire ([`MIX_OWNER_SAMPLES`] de sa voix) suivi sans pause de la
/// voix de l'autre (silences retirés au seuil `voiced_threshold`, 0 : par défaut).
pub fn one_breath_mixes(
    commands: &[Vec<f32>],
    impostors: &[Vec<f32>],
    voiced_threshold: f32,
) -> Vec<Vec<f32>> {
    let floor = if voiced_threshold > 0.0 {
        voiced_threshold
    } else {
        EnergyGate::new().voiced_threshold()
    };
    let Some(owner) = commands.first() else {
        return Vec::new();
    };
    let owner_voice: Vec<f32> = voice_groups(owner, floor)
        .into_iter()
        .flat_map(|g| g.pcm)
        .collect();
    let mut mixes = Vec::new();
    for impostor in impostors {
        let other: Vec<f32> = voice_groups(impostor, floor)
            .into_iter()
            .flat_map(|g| g.pcm)
            .collect();
        if other.is_empty() {
            continue;
        }
        for len in MIX_OWNER_SAMPLES {
            if owner_voice.len() < len {
                continue;
            }
            let mut mix = owner_voice[..len].to_vec();
            mix.extend_from_slice(&other);
            mixes.push(mix);
        }
    }
    mixes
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
        short.extend(s.trailing);
        short.extend(s.chunks);
    }
    let command_mean = whole.iter().sum::<f32>() / whole.len() as f32;
    if command_mean - WEAK_VOICE_BASE < MIN_OWNER_LEAD {
        return Err(CalibrationError::WeakVoice { mean: command_mean });
    }
    let population: Vec<f32> = whole.iter().chain(&windows).copied().collect();
    let owner_low = percentile(&population, 0.05);
    let mut accept = owner_threshold(&population)
        .unwrap_or(ACCEPT_THRESHOLD)
        .clamp(MIN_ACCEPT, MAX_ACCEPT);

    let mut impostor_scores = Vec::new();
    let mut impostor_short = Vec::new();
    let mut impostor_windows = Vec::new();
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
        impostor_windows.extend(&s.windows);
        impostor_scores.extend(s.windows);
        impostor_short.extend(s.trailing);
        impostor_short.extend(s.chunks);
    }
    let mut max_mix = 0.0f32;
    for pcm in input.mixes.iter().filter(|p| p.len() >= MIN_EMBED_SAMPLES) {
        let s = clip_scores(model, print, pcm, floor)?;
        if s.unjudged {
            continue;
        }
        // Le moteur accepte un mélange seulement si le segment entier et toutes ses fenêtres
        // de 1 s passent le seuil d'acceptation : son score est la plus basse de ces valeurs.
        // Un reste final court est jugé au plancher : il compte parmi les morceaux courts.
        let lowest = s.windows.iter().fold(s.whole, |m, &x| m.min(x));
        impostor_scores.push(lowest);
        if let Some(window) = min_of(&s.windows) {
            impostor_windows.push(window);
        }
        impostor_short.extend(s.trailing);
        max_mix = max_mix.max(lowest);
    }
    let max_impostor = max_of(impostor_scores.iter().copied());
    let max_impostor_short = max_of(impostor_short.iter().copied());
    let owner_min = min_of(&population).unwrap_or(0.0);
    if !impostor_scores.is_empty() && owner_min - max_impostor < MIN_SEPARATION {
        return Err(CalibrationError::ThinMargin {
            accept,
            impostor: max_impostor,
        });
    }
    if !impostor_scores.is_empty() && accept - max_impostor < IMPOSTOR_MARGIN {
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
        // Comme pour l'acceptation : le plancher monte, et s'il dépasse alors le seuil
        // d'acceptation ou le 5e centile du propriétaire, l'enrôlement est refusé.
        floor = max_impostor_short + FLOOR_IMPOSTOR_MARGIN;
        let owner_short_low = if short.is_empty() {
            f32::INFINITY
        } else {
            percentile(&short, 0.05)
        };
        if floor > accept || floor > owner_short_low {
            return Err(CalibrationError::ThinMargin {
                accept: floor,
                impostor: max_impostor_short,
            });
        }
    }

    // Windows: the default, raised only to stay clear of other voices' windows. Never moved by
    // the owner's scores: lowering would open the door to other voices, and raising from scores
    // of the same sitting as the voiceprint (higher than later days) refused the owner.
    let max_impostor_window = max_of(impostor_windows.iter().copied());
    let mut window = MIN_WINDOW.min(accept);
    if !impostor_windows.is_empty() && window - max_impostor_window < FLOOR_IMPOSTOR_MARGIN {
        window = max_impostor_window + FLOOR_IMPOSTOR_MARGIN;
        let owner_window_low = if windows.is_empty() {
            f32::INFINITY
        } else {
            percentile(&windows, 0.05)
        };
        if window > accept || window > owner_window_low {
            return Err(CalibrationError::ThinWindowMargin {
                window,
                impostor: max_impostor_window,
            });
        }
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
            window,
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
            max_impostor_window,
            max_mix,
        },
    })
}
