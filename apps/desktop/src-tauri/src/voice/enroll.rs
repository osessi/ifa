//! Enrôlement : 30 s de parole libre (comptées par le VAD), puis les phrases d'essai de la
//! calibration, chacune enregistrée à part ; enfin empreinte, calibration et voix étrangères.
//! With the step 2b wake models, five « Ifa » takes then teach the owner's wake verifier.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use ifa_voice::calibration::{
    calibrate, one_breath_mixes, CalibrationError, CalibrationInput, VoiceProfile,
};
use ifa_voice::tts::{Synth, VoiceInfo};
use ifa_voice::wake::{EnrollWakeModels, OwwEmbedding, OWW_WINDOW};
use ifa_voice::{
    enroll, wake_windows, AudioSource, Embedder, EnergyGate, ProbSource, Segment, Segmenter,
    SegmenterCfg, VoiceError, WakeVerifier, FRAME, MIN_ACCEPT_MS, MIN_EMBED_SAMPLES, SAMPLE_RATE,
};
use serde::{Deserialize, Serialize};

/// Durée d'une trame en millisecondes.
const FRAME_MS: u64 = (FRAME as u64 * 1000) / SAMPLE_RATE as u64;

/// « Ifa » takes per round, how many the model must hear, rounds before giving up.
const WAKE_TAKES: usize = 5;
const WAKE_TAKES_HEARD: usize = 3;
const WAKE_ROUNDS: usize = 2;
/// Positive windows kept per heard take: its highest scores.
const WAKE_WINDOWS_PER_TAKE: usize = 3;
/// Audio kept before each take: more than a window (1.28 s), so the windows around « Ifa »
/// hold room audio as in the live stream, not the stream-start priming.
const WAKE_PRE_ROLL_MS: u32 = 1_500;

type Window = [OwwEmbedding; OWW_WINDOW];

/// Mic level sent during the takes: every 3 frames (≈ 100 ms), 0 at −60 dBFS, 1 at 0 dBFS.
const LEVEL_EVERY_FRAMES: usize = 3;
const LEVEL_FLOOR_DB: f32 = -60.0;

fn level(frame: &[f32]) -> f32 {
    let rms = (frame.iter().map(|v| v * v).sum::<f32>() / frame.len() as f32).sqrt();
    let db = 20.0 * rms.max(1e-9).log10();
    (1.0 - db / LEVEL_FLOOR_DB).clamp(0.0, 1.0)
}

/// Nature d'une phrase d'essai.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PhraseKind {
    Command,
    Stop,
}

/// Phrase d'essai affichée à l'utilisateur (`voice.enroll.phrases` de `fr.json`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Phrase {
    pub kind: PhraseKind,
    pub text: String,
}

/// Réglages de la capture d'enrôlement.
#[derive(Debug, Clone)]
pub struct EnrollCfg {
    /// Parole libre à entendre (VAD) : 30 s.
    pub target_speech_ms: u64,
    /// Free speech enough for a good voiceprint when the owner ends the reading early
    /// (« J'ai fini »): above the voiceprint's own 20 s minimum.
    pub min_speech_ms: u64,
    /// Au-delà, abandon (trop de silence).
    pub max_free_ms: u64,
    /// Attente maximale d'une phrase d'essai.
    pub phrase_timeout_ms: u64,
    /// Après ce temps sans un seul échantillon non nul, le micro est muet (accès refusé).
    pub silent_after_ms: u64,
    /// Probabilité VAD au-dessus de laquelle une trame compte comme parole.
    pub speech_prob: f32,
    /// Segmenteur des phrases : une pause plus longue qu'en usage normal, pour ne pas couper
    /// « Ifa, … » à la virgule.
    pub phrases: SegmenterCfg,
    /// Capture terminée mais jamais validée (`voice_enroll_finish`) : la session est close après
    /// ce délai et la voix repart.
    pub captured_timeout: std::time::Duration,
}

impl Default for EnrollCfg {
    fn default() -> Self {
        Self {
            target_speech_ms: 30_000,
            min_speech_ms: 24_000,
            max_free_ms: 120_000,
            phrase_timeout_ms: 30_000,
            silent_after_ms: 3_000,
            speech_prob: 0.5,
            phrases: SegmenterCfg {
                min_silence_ms: 700,
                max_segment_ms: 10_000,
                ..SegmenterCfg::default()
            },
            captured_timeout: std::time::Duration::from_secs(300),
        }
    }
}

/// The free reading, shared with the hub: speech heard so far, and the owner's « J'ai fini ».
#[derive(Debug, Default)]
pub struct Reading {
    pub speech_ms: AtomicU64,
    pub done: AtomicBool,
}

impl Reading {
    /// « J'ai fini »: `Ok` when enough speech was heard (the reading ends at the next frame),
    /// else the speech still missing, in ms.
    pub fn finish(&self, min_speech_ms: u64) -> Result<(), u64> {
        let heard = self.speech_ms.load(Ordering::Acquire);
        if heard < min_speech_ms {
            return Err(min_speech_ms - heard);
        }
        self.done.store(true, Ordering::Release);
        Ok(())
    }
}

/// Pourquoi une phrase est redemandée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RetryReason {
    TooShort,
}

/// Événement de l'enrôlement (événement Tauri `voice-enroll`). Miroir TypeScript :
/// `apps/desktop/src/voice/enrollSteps.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum EnrollEvent {
    /// Parole libre entendue jusqu'ici.
    Progress {
        speech_ms: u64,
        target_ms: u64,
    },
    /// Phrase d'essai à dire maintenant.
    Phrase {
        index: usize,
        total: usize,
        text: String,
    },
    Retry {
        index: usize,
        reason: RetryReason,
    },
    /// « Ifa » take to say now; `retry`: the model heard too few takes of the first round.
    WakeTake {
        index: usize,
        total: usize,
        retry: bool,
    },
    /// The « Ifa » take `index` was judged: `heard` by the model, or not (nothing said too).
    WakeHeard {
        index: usize,
        heard: bool,
    },
    /// Mic level 0..1 while an « Ifa » take is awaited.
    Level {
        level: f32,
    },
    /// Tout est enregistré : `voice_enroll_finish` peut calculer l'empreinte.
    Captured,
    Failed {
        message: String,
    },
}

/// Échec de l'enrôlement.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EnrollError {
    #[error("enrôlement annulé")]
    Cancelled,
    /// Le micro ne livre que des zéros : accès refusé par le système.
    #[error("le micro ne transmet aucun son")]
    MicSilent,
    #[error("pas assez de parole entendue")]
    NotEnoughSpeech,
    #[error("phrase {0} non entendue")]
    PhraseTimeout(usize),
    #[error(transparent)]
    Voice(#[from] VoiceError),
    #[error(transparent)]
    Calibration(#[from] CalibrationError),
}

/// Audio capturé, prêt pour l'empreinte et la calibration.
#[derive(Clone, Default)]
pub struct Captured {
    /// Parole libre (trames voisées selon le VAD).
    pub free: Vec<f32>,
    pub commands: Vec<Vec<f32>>,
    pub stops: Vec<Vec<f32>>,
    /// Wake verifier windows: the best of each heard « Ifa » take, and every window of the
    /// raw reading and the « Fa, stop » segments (past the priming). Empty without the step 2b models or when too few takes were heard.
    pub wake_pos: Vec<Window>,
    pub wake_neg: Vec<Window>,
    /// Seuil de voisement appris sur tout le micro pendant la capture (celui avec lequel le
    /// moteur découpera la voix).
    pub voiced_threshold: f32,
}

impl std::fmt::Debug for Captured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Captured")
            .field("free_samples", &self.free.len())
            .field("commands", &self.commands.len())
            .field("stops", &self.stops.len())
            .field("wake_pos", &self.wake_pos.len())
            .field("wake_neg", &self.wake_neg.len())
            .finish()
    }
}

fn next(source: &mut dyn AudioSource, gate: &mut EnergyGate) -> Result<[f32; FRAME], EnrollError> {
    match source.next_frame()? {
        Some(frame) => {
            gate.open(&frame);
            Ok(frame)
        }
        None => Err(EnrollError::Voice(VoiceError::Audio(
            "le micro s'est arrêté".into(),
        ))),
    }
}

/// Next segment of `segmenter`; [`EnrollError::PhraseTimeout`] after
/// [`EnrollCfg::phrase_timeout_ms`] without one. With `levels`, the mic level is sent
/// ([`EnrollEvent::Level`]).
#[allow(clippy::too_many_arguments)]
fn next_segment(
    source: &mut dyn AudioSource,
    vad: &mut dyn ProbSource,
    gate: &mut EnergyGate,
    segmenter: &mut Segmenter,
    cfg: &EnrollCfg,
    cancel: &AtomicBool,
    index: usize,
    levels: Option<&dyn Fn(EnrollEvent)>,
) -> Result<Segment, EnrollError> {
    let mut waited_ms = 0u64;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(EnrollError::Cancelled);
        }
        let frame = next(source, gate)?;
        if let Some(emit) =
            levels.filter(|_| waited_ms.is_multiple_of(LEVEL_EVERY_FRAMES as u64 * FRAME_MS))
        {
            emit(EnrollEvent::Level {
                level: level(&frame),
            });
        }
        waited_ms += FRAME_MS;
        if waited_ms > cfg.phrase_timeout_ms {
            return Err(EnrollError::PhraseTimeout(index));
        }
        let prob = vad.prob(&frame)?;
        if let Some(segment) = segmenter.push(&frame, prob) {
            return Ok(segment);
        }
    }
}

/// The « Ifa » takes: rounds of [`WAKE_TAKES`] until the model hears at least
/// [`WAKE_TAKES_HEARD`] of one round, at most [`WAKE_ROUNDS`]. Gives the best windows of the
/// heard takes, or nothing (no verifier; the base model stays alone). A take nobody says
/// (timeout) is an unheard take; a model failure only skips the step.
fn wake_takes(
    source: &mut dyn AudioSource,
    vad: &mut dyn ProbSource,
    gate: &mut EnergyGate,
    models: &mut EnrollWakeModels,
    cfg: &EnrollCfg,
    cancel: &AtomicBool,
    emit: &dyn Fn(EnrollEvent),
) -> Result<Vec<Window>, EnrollError> {
    let (features, ifa) = models;
    let threshold = ifa.threshold();
    let takes_cfg = SegmenterCfg {
        pre_roll_ms: WAKE_PRE_ROLL_MS,
        ..cfg.phrases
    };
    for round in 0..WAKE_ROUNDS {
        let mut positives = Vec::new();
        let mut heard = 0;
        for index in 0..WAKE_TAKES {
            emit(EnrollEvent::WakeTake {
                index,
                total: WAKE_TAKES,
                retry: round > 0,
            });
            vad.reset();
            let mut segmenter = Segmenter::new(takes_cfg);
            let take = next_segment(
                source,
                vad,
                gate,
                &mut segmenter,
                cfg,
                cancel,
                index,
                Some(emit),
            );
            let take = match take {
                Ok(take) => take,
                Err(EnrollError::PhraseTimeout(_)) => {
                    emit(EnrollEvent::WakeHeard {
                        index,
                        heard: false,
                    });
                    continue;
                }
                Err(e) => return Err(e),
            };
            let mut windows = match wake_windows(features.as_mut(), ifa.as_mut(), &take.pcm) {
                Ok(windows) => windows,
                Err(e) => {
                    log::warn!("enrôlement : prises « Ifa » non jugées : {e}");
                    return Ok(Vec::new());
                }
            };
            windows.sort_by(|a, b| b.0.total_cmp(&a.0));
            let take_heard = windows
                .first()
                .is_some_and(|(score, _)| *score >= threshold);
            emit(EnrollEvent::WakeHeard {
                index,
                heard: take_heard,
            });
            if take_heard {
                heard += 1;
                positives.extend(
                    windows
                        .into_iter()
                        .take(WAKE_WINDOWS_PER_TAKE)
                        .map(|(_, w)| w),
                );
            }
        }
        log::info!("enrôlement : {heard} prises « Ifa » sur {WAKE_TAKES} entendues");
        if heard >= WAKE_TAKES_HEARD {
            return Ok(positives);
        }
    }
    Ok(Vec::new())
}

/// Capture la parole libre puis chaque phrase, puis les prises « Ifa » quand `wake` (modèles
/// de l'étape 2b) est là. Bloquant (fil de l'enrôlement) ; `cancel` est lu à chaque trame.
/// The reading also ends once `reading.done` is set (enough speech checked by
/// [`Reading::finish`]).
#[allow(clippy::too_many_arguments)]
pub fn capture(
    source: &mut dyn AudioSource,
    vad: &mut dyn ProbSource,
    phrases: &[Phrase],
    mut wake: Option<EnrollWakeModels>,
    cfg: &EnrollCfg,
    cancel: &AtomicBool,
    reading_state: &Reading,
    emit: &dyn Fn(EnrollEvent),
) -> Result<Captured, EnrollError> {
    let mut captured = Captured::default();
    // Même bruit de fond que la porte du moteur : seuil de voisement de la calibration.
    let mut gate = EnergyGate::new();
    let mut speech_ms = 0u64;
    let mut elapsed_ms = 0u64;
    let mut heard_anything = false;
    // Raw reading, pauses included, and the « Fa, stop » segments with a long pre-roll: the
    // verifier's negatives (only with the wake models).
    let mut reading = Vec::new();
    let mut stop_streams: Vec<Vec<f32>> = Vec::new();
    let close = cfg.phrases.close;
    emit(EnrollEvent::Progress {
        speech_ms: 0,
        target_ms: cfg.target_speech_ms,
    });
    while speech_ms < cfg.target_speech_ms {
        if cancel.load(Ordering::Acquire) {
            return Err(EnrollError::Cancelled);
        }
        if reading_state.done.load(Ordering::Acquire) {
            log::info!("enrollment: reading ended by the owner after {speech_ms} ms of speech");
            break;
        }
        let frame = next(source, &mut gate)?;
        elapsed_ms += FRAME_MS;
        heard_anything |= frame.iter().any(|s| *s != 0.0);
        if !heard_anything && elapsed_ms >= cfg.silent_after_ms {
            return Err(EnrollError::MicSilent);
        }
        if elapsed_ms > cfg.max_free_ms {
            return Err(EnrollError::NotEnoughSpeech);
        }
        if wake.is_some() {
            reading.extend_from_slice(&frame);
        }
        let prob = vad.prob(&frame)?;
        // Les trames proches de la parole sont gardées (fins de mots), les longs silences non.
        if prob >= close {
            captured.free.extend_from_slice(&frame);
        }
        if prob >= cfg.speech_prob {
            speech_ms += FRAME_MS;
            reading_state.speech_ms.store(speech_ms, Ordering::Release);
            if (speech_ms / FRAME_MS).is_multiple_of(8) || speech_ms >= cfg.target_speech_ms {
                emit(EnrollEvent::Progress {
                    speech_ms: speech_ms.min(cfg.target_speech_ms),
                    target_ms: cfg.target_speech_ms,
                });
            }
        }
    }

    let total = phrases.len();
    // Pre-roll the segmenter keeps for a phrase (whole frames, at least `pre_roll_ms`).
    let phrase_pre_roll =
        (cfg.phrases.pre_roll_ms * SAMPLE_RATE / 1000).div_ceil(FRAME as u32) as usize * FRAME;
    for (index, phrase) in phrases.iter().enumerate() {
        emit(EnrollEvent::Phrase {
            index,
            total,
            text: phrase.text.clone(),
        });
        vad.reset();
        // With the wake models, a « Fa, stop » is also a verifier negative: recorded with the
        // takes' longer pre-roll so its windows hold room audio, as live; the calibration
        // still gets the usual pre-roll.
        let wake_negative = wake.is_some() && phrase.kind == PhraseKind::Stop;
        let mut segmenter = Segmenter::new(match wake_negative {
            true => SegmenterCfg {
                pre_roll_ms: WAKE_PRE_ROLL_MS,
                ..cfg.phrases
            },
            false => cfg.phrases,
        });
        let pcm = loop {
            let mut segment = next_segment(
                source,
                vad,
                &mut gate,
                &mut segmenter,
                cfg,
                cancel,
                index,
                None,
            )?;
            if wake_negative {
                let start = segment.speech_start.saturating_sub(phrase_pre_roll);
                stop_streams.push(segment.pcm.clone());
                segment.pcm.drain(..start);
            }
            let long_enough = match phrase.kind {
                PhraseKind::Command => segment.speech_ms >= MIN_ACCEPT_MS,
                PhraseKind::Stop => segment.pcm.len() >= MIN_EMBED_SAMPLES,
            };
            if long_enough {
                break segment.pcm;
            }
            emit(EnrollEvent::Retry {
                index,
                reason: RetryReason::TooShort,
            });
        };
        match phrase.kind {
            PhraseKind::Command => captured.commands.push(pcm),
            PhraseKind::Stop => captured.stops.push(pcm),
        }
    }
    if let Some(models) = wake.as_mut() {
        captured.wake_pos = wake_takes(source, vad, &mut gate, models, cfg, cancel, emit)?;
        if !captured.wake_pos.is_empty() {
            // Negatives like live candidates: one stream of the raw reading then each
            // « Fa, stop » segment (no « Ifa »; room audio before, silence after), without
            // the windows that still hold the stream-start priming.
            reading.extend(stop_streams.iter().flatten());
            let (features, ifa) = models;
            match wake_windows(features.as_mut(), ifa.as_mut(), &reading) {
                Ok(windows) => {
                    captured.wake_neg = windows
                        .into_iter()
                        .skip(OWW_WINDOW)
                        .map(|(_, w)| w)
                        .collect()
                }
                Err(e) => {
                    log::warn!("enrôlement : lecture non jugée par le mot d'éveil : {e}");
                    captured.wake_pos.clear();
                }
            }
        }
    }
    captured.voiced_threshold = gate.voiced_threshold();
    emit(EnrollEvent::Captured);
    Ok(captured)
}

/// Voix étrangères pour la calibration : les voix de synthèse installées disent les phrases
/// d'essai. Rien n'est livré avec l'app (les fixtures de test ne doivent jamais l'être) ; les
/// voix françaises d'abord, au plus `max_voices`. Un rendu en échec est ignoré.
pub fn impostor_clips(
    synth: &mut dyn Synth,
    voices: &[VoiceInfo],
    phrases: &[String],
    max_voices: usize,
) -> Vec<Vec<f32>> {
    let mut ordered: Vec<&VoiceInfo> = voices.iter().collect();
    ordered.sort_by_key(|v| !v.lang.to_ascii_lowercase().starts_with("fr"));
    let mut clips = Vec::new();
    for voice in ordered.into_iter().take(max_voices) {
        for text in phrases {
            match synth.render(text, &voice.id) {
                Ok(pcm) if pcm.len() >= MIN_EMBED_SAMPLES => clips.push(pcm),
                Ok(_) => {}
                Err(e) => log::warn!("voix étrangère non rendue : {e}"),
            }
        }
    }
    clips
}

/// Empreinte de la parole libre, puis calibration sur les phrases d'essai, les voix étrangères et
/// leurs mélanges d'un souffle avec le propriétaire. Seuls les scores sont journalisés.
pub fn build_profile(
    model: &mut dyn Embedder,
    captured: &Captured,
    impostors: Vec<Vec<f32>>,
) -> Result<VoiceProfile, EnrollError> {
    let print = enroll(model, &captured.free)?;
    // Début d'une phrase du propriétaire enchaîné sans pause sur une autre voix.
    let mixes = one_breath_mixes(&captured.commands, &impostors, captured.voiced_threshold);
    let input = CalibrationInput {
        commands: captured.commands.clone(),
        stops: captured.stops.clone(),
        impostors,
        mixes,
        voiced_threshold: captured.voiced_threshold,
    };
    let calibration = calibrate(model, &print, &input)?;
    log::info!(
        "calibration de la voix : seuils {:?}, scores {:?}",
        calibration.thresholds,
        calibration.report
    );
    let wake_verifier = match captured.wake_pos.is_empty() {
        true => None,
        false => WakeVerifier::train(&captured.wake_pos, &captured.wake_neg)
            .inspect(|v| log::info!("vérificateur d'éveil appris : seuil {:.2}", v.threshold))
            .inspect_err(|e| log::warn!("vérificateur d'éveil non appris : {e}"))
            .ok(),
    };
    Ok(VoiceProfile {
        print,
        thresholds: calibration.thresholds,
        wake_verifier,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_voice::speaker::EMBEDDING_DIM;
    use ifa_voice::tts::VoiceQuality;
    use ifa_voice::wake::{OwwFeatures, WakeClassifier, OWW_EMBEDDING_DIM};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Source factice : les trames données, puis du silence non nul (bruit de fond très faible).
    struct Frames(VecDeque<[f32; FRAME]>);

    impl AudioSource for Frames {
        fn next_frame(&mut self) -> Result<Option<[f32; FRAME]>, VoiceError> {
            Ok(Some(self.0.pop_front().unwrap_or([1e-4; FRAME])))
        }
    }

    /// VAD factice : parole quand l'amplitude dépasse 0,05.
    struct LoudIsSpeech;
    impl ProbSource for LoudIsSpeech {
        fn prob(&mut self, frame: &[f32]) -> Result<f32, VoiceError> {
            Ok(if frame.iter().any(|s| s.abs() > 0.05) {
                0.9
            } else {
                0.0
            })
        }
        fn reset(&mut self) {}
    }

    fn voiced(n: usize) -> Vec<[f32; FRAME]> {
        vec![std::array::from_fn(|i| 0.3 * (i as f32 * 0.2).sin()); n]
    }

    fn quiet(n: usize) -> Vec<[f32; FRAME]> {
        vec![[1e-4; FRAME]; n]
    }

    fn phrases() -> Vec<Phrase> {
        vec![
            Phrase {
                kind: PhraseKind::Command,
                text: "Ifa, quelle heure est-il ?".into(),
            },
            Phrase {
                kind: PhraseKind::Stop,
                text: "Fa, stop.".into(),
            },
        ]
    }

    fn cfg() -> EnrollCfg {
        EnrollCfg {
            target_speech_ms: 3_200,
            max_free_ms: 20_000,
            phrase_timeout_ms: 5_000,
            ..EnrollCfg::default()
        }
    }

    type Log = Mutex<Vec<EnrollEvent>>;

    fn events() -> (Log, fn(&Log, EnrollEvent)) {
        (Mutex::default(), |m, e| m.lock().unwrap().push(e))
    }

    #[test]
    fn enroll_event_serializes_like_ts_mirror() {
        use serde_json::json;
        let cases = [
            (
                EnrollEvent::Progress {
                    speech_ms: 100,
                    target_ms: 30_000,
                },
                json!({ "kind": "progress", "speechMs": 100, "targetMs": 30000 }),
            ),
            (
                EnrollEvent::Phrase {
                    index: 1,
                    total: 8,
                    text: "Fa, stop.".into(),
                },
                json!({ "kind": "phrase", "index": 1, "total": 8, "text": "Fa, stop." }),
            ),
            (
                EnrollEvent::Retry {
                    index: 0,
                    reason: RetryReason::TooShort,
                },
                json!({ "kind": "retry", "index": 0, "reason": "tooShort" }),
            ),
            (
                EnrollEvent::WakeTake {
                    index: 2,
                    total: 5,
                    retry: true,
                },
                json!({ "kind": "wakeTake", "index": 2, "total": 5, "retry": true }),
            ),
            (
                EnrollEvent::WakeHeard {
                    index: 2,
                    heard: false,
                },
                json!({ "kind": "wakeHeard", "index": 2, "heard": false }),
            ),
            (
                EnrollEvent::Level { level: 0.5 },
                json!({ "kind": "level", "level": 0.5 }),
            ),
            (EnrollEvent::Captured, json!({ "kind": "captured" })),
            (
                EnrollEvent::Failed {
                    message: "x".into(),
                },
                json!({ "kind": "failed", "message": "x" }),
            ),
        ];
        for (event, expected) in cases {
            assert_eq!(serde_json::to_value(&event).unwrap(), expected);
        }
    }

    #[test]
    fn free_speech_counts_only_what_the_vad_hears_then_records_each_phrase() {
        // 3,2 s de parole libre entrecoupée de silence, puis une commande d'1,3 s et un « stop ».
        let mut frames = Vec::new();
        for _ in 0..5 {
            frames.extend(voiced(20));
            frames.extend(quiet(30));
        }
        frames.extend(quiet(10));
        frames.extend(voiced(40));
        frames.extend(quiet(40));
        frames.extend(voiced(15));
        frames.extend(quiet(40));
        let mut source = Frames(frames.into());
        let (log, push) = events();
        let captured = capture(
            &mut source,
            &mut LoudIsSpeech,
            &phrases(),
            None,
            &cfg(),
            &AtomicBool::new(false),
            &Reading::default(),
            &|e| push(&log, e),
        )
        .unwrap();
        // Seules les trames de parole sont gardées : 100 trames voisées.
        assert_eq!(captured.free.len(), 100 * FRAME);
        assert_eq!(captured.commands.len(), 1);
        assert_eq!(captured.stops.len(), 1);
        assert!(captured.voiced_threshold > 0.0);
        let log = log.into_inner().unwrap();
        assert!(log.contains(&EnrollEvent::Progress {
            speech_ms: 3_200,
            target_ms: 3_200
        }));
        let phrases_shown: Vec<usize> = log
            .iter()
            .filter_map(|e| match e {
                EnrollEvent::Phrase { index, .. } => Some(*index),
                _ => None,
            })
            .collect();
        assert_eq!(phrases_shown, [0, 1]);
        assert_eq!(log.last(), Some(&EnrollEvent::Captured));
        // Without the step 2b models, no « Ifa » takes.
        assert!(!log
            .iter()
            .any(|e| matches!(e, EnrollEvent::WakeTake { .. })));
        assert!(captured.wake_pos.is_empty() && captured.wake_neg.is_empty());
    }

    /// Fake features: a chunk's mean absolute value (first half of the embedding) and its
    /// mean (second half): a sine « Ifa » and a constant « other word » differ only there.
    struct Loudness;
    impl OwwFeatures for Loudness {
        fn reset(&mut self) {}
        fn push(&mut self, chunk: &[f32]) -> Result<OwwEmbedding, VoiceError> {
            let n = chunk.len() as f32;
            let loud = chunk.iter().map(|v| v.abs()).sum::<f32>() / n;
            let mean = chunk.iter().sum::<f32>() / n;
            Ok(std::array::from_fn(|i| {
                if i < OWW_EMBEDDING_DIM / 2 {
                    loud
                } else {
                    mean
                }
            }))
        }
        fn primed_window(&self) -> [OwwEmbedding; OWW_WINDOW] {
            [[0.0; OWW_EMBEDDING_DIM]; OWW_WINDOW]
        }
    }

    /// Fake « Ifa » model: hears a loud last chunk (`deaf`: never).
    struct HearsLoud {
        deaf: bool,
    }
    impl WakeClassifier for HearsLoud {
        fn score(&mut self, window: &[OwwEmbedding]) -> Result<f32, VoiceError> {
            Ok(if !self.deaf && window[OWW_WINDOW - 1][0] > 0.05 {
                0.9
            } else {
                0.1
            })
        }
    }

    fn wake_models(deaf: bool) -> Option<EnrollWakeModels> {
        Some((Box::new(Loudness), Box::new(HearsLoud { deaf })))
    }

    /// A word that is not « Ifa » for [`Loudness`]: constant signal.
    fn other_word(n: usize) -> Vec<[f32; FRAME]> {
        vec![[0.3; FRAME]; n]
    }

    /// Reading and the two phrases (other words), then `takes` sine « Ifa » takes, each
    /// after a pause.
    fn frames_with_takes(takes: usize) -> VecDeque<[f32; FRAME]> {
        let mut frames = Vec::new();
        for _ in 0..5 {
            frames.extend(other_word(20));
            frames.extend(quiet(30));
        }
        for n in [40, 15] {
            // The next phrase is said after a pause longer than the takes' pre-roll.
            frames.extend(quiet(50));
            frames.extend(other_word(n));
            frames.extend(quiet(40));
        }
        for _ in 0..takes {
            frames.extend(quiet(50));
            frames.extend(voiced(15));
            frames.extend(quiet(30));
        }
        frames.into()
    }

    fn heard_events(log: &[EnrollEvent]) -> Vec<bool> {
        log.iter()
            .filter_map(|e| match e {
                EnrollEvent::WakeHeard { heard, .. } => Some(*heard),
                _ => None,
            })
            .collect()
    }

    fn wake_events(log: &[EnrollEvent]) -> Vec<(usize, bool)> {
        log.iter()
            .filter_map(|e| match e {
                EnrollEvent::WakeTake { index, retry, .. } => Some((*index, *retry)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn wake_takes_teach_the_verifier() {
        let mut source = Frames(frames_with_takes(5));
        let (log, push) = events();
        let captured = capture(
            &mut source,
            &mut LoudIsSpeech,
            &phrases(),
            wake_models(false),
            &cfg(),
            &AtomicBool::new(false),
            &Reading::default(),
            &|e| push(&log, e),
        )
        .unwrap();
        let log = log.into_inner().unwrap();
        let takes: Vec<(usize, bool)> = (0..5).map(|i| (i, false)).collect();
        assert_eq!(wake_events(&log), takes, "after the phrases, five takes");
        assert_eq!(heard_events(&log), [true; 5], "each take is judged");
        let levels: Vec<f32> = log
            .iter()
            .filter_map(|e| match e {
                EnrollEvent::Level { level } => Some(*level),
                _ => None,
            })
            .collect();
        assert!(levels.iter().all(|l| (0.0..=1.0).contains(l)));
        assert!(levels.iter().any(|l| *l > 0.5), "the voice moves the level");
        assert!(levels.iter().any(|l| *l < 0.1), "silence does not");
        let first_take = log
            .iter()
            .position(|e| matches!(e, EnrollEvent::WakeTake { .. }))
            .unwrap();
        assert!(
            !log[..first_take]
                .iter()
                .any(|e| matches!(e, EnrollEvent::Level { .. })),
            "the level is only sent during the takes"
        );
        assert_eq!(log.last(), Some(&EnrollEvent::Captured));
        assert_eq!(captured.wake_pos.len(), 5 * WAKE_WINDOWS_PER_TAKE);
        // The calibration gets the same phrases as without the wake models.
        let without = capture(
            &mut Frames(frames_with_takes(5)),
            &mut LoudIsSpeech,
            &phrases(),
            None,
            &cfg(),
            &AtomicBool::new(false),
            &Reading::default(),
            &|_| {},
        )
        .unwrap();
        assert_eq!(
            (&captured.commands, &captured.stops),
            (&without.commands, &without.stops)
        );
        // The raw reading (pauses included) and the « stop » segment, minus the priming.
        assert!(captured.wake_neg.len() > captured.free.len() / 1280);
        assert!(
            !captured
                .wake_neg
                .iter()
                .flatten()
                .any(|e| e.iter().all(|v| *v == 0.0)),
            "no window holds the priming"
        );
        let tone = |s: f32| -> Vec<f32> {
            (0..(s * SAMPLE_RATE as f32) as usize)
                .map(|i| 0.3 * (i as f32 * 0.2).sin())
                .collect()
        };
        let captured = Captured {
            free: tone(30.0),
            commands: (0..5).map(|_| tone(2.0)).collect(),
            stops: (0..3).map(|_| tone(0.8)).collect(),
            voiced_threshold: 0.001,
            ..captured
        };
        let profile = build_profile(&mut SameVoice, &captured, Vec::new()).unwrap();
        let verifier = profile.wake_verifier.expect("verifier");
        assert!(verifier.is_valid());
        // An isolated word between silences, accepted by the base model: only « Ifa » passes.
        let peak_score = |word: Vec<[f32; FRAME]>| {
            let clip: Vec<f32> = [quiet(50), word, quiet(30)].concat().concat();
            let windows =
                wake_windows(&mut Loudness, &mut HearsLoud { deaf: false }, &clip).unwrap();
            let best = windows.iter().map(|(s, _)| *s).fold(0.0, f32::max);
            let (score, window) = windows.iter().find(|(s, _)| *s == best).unwrap();
            assert!(*score >= 0.5, "the base model accepts it");
            verifier.score(window)
        };
        assert!(peak_score(other_word(15)) < verifier.threshold);
        assert!(peak_score(voiced(15)) >= verifier.threshold);
    }

    #[test]
    fn silent_wake_takes_never_abort_the_enrollment() {
        let mut source = Frames(frames_with_takes(0));
        let (log, push) = events();
        let captured = capture(
            &mut source,
            &mut LoudIsSpeech,
            &phrases(),
            wake_models(false),
            &cfg(),
            &AtomicBool::new(false),
            &Reading::default(),
            &|e| push(&log, e),
        )
        .unwrap();
        let log = log.into_inner().unwrap();
        assert_eq!(
            wake_events(&log).len(),
            2 * WAKE_TAKES,
            "each take times out"
        );
        assert_eq!(heard_events(&log), [false; 2 * WAKE_TAKES]);
        assert_eq!(log.last(), Some(&EnrollEvent::Captured));
        assert!(captured.wake_pos.is_empty(), "no verifier");
        assert!(!captured.free.is_empty());
        assert_eq!((captured.commands.len(), captured.stops.len()), (1, 1));
    }

    #[test]
    fn unheard_wake_takes_are_asked_again_then_skipped() {
        let mut source = Frames(frames_with_takes(10));
        let (log, push) = events();
        let captured = capture(
            &mut source,
            &mut LoudIsSpeech,
            &phrases(),
            wake_models(true),
            &cfg(),
            &AtomicBool::new(false),
            &Reading::default(),
            &|e| push(&log, e),
        )
        .unwrap();
        let log = log.into_inner().unwrap();
        let takes: Vec<(usize, bool)> = (0..5)
            .map(|i| (i, false))
            .chain((0..5).map(|i| (i, true)))
            .collect();
        assert_eq!(wake_events(&log), takes, "a second round, then no more");
        assert_eq!(heard_events(&log), [false; 10]);
        assert_eq!(log.last(), Some(&EnrollEvent::Captured));
        assert!(captured.wake_pos.is_empty(), "no verifier");
    }

    #[test]
    fn a_too_short_command_is_asked_again() {
        let mut frames = voiced(100);
        frames.extend(quiet(30));
        frames.extend(voiced(10)); // 0,32 s : trop court pour une commande
        frames.extend(quiet(40));
        frames.extend(voiced(40));
        frames.extend(quiet(40));
        frames.extend(voiced(15));
        frames.extend(quiet(40));
        let mut source = Frames(frames.into());
        let (log, push) = events();
        let captured = capture(
            &mut source,
            &mut LoudIsSpeech,
            &phrases(),
            None,
            &cfg(),
            &AtomicBool::new(false),
            &Reading::default(),
            &|e| push(&log, e),
        )
        .unwrap();
        assert_eq!(captured.commands.len(), 1);
        assert!(captured.commands[0].len() >= 40 * FRAME);
        assert!(log.into_inner().unwrap().contains(&EnrollEvent::Retry {
            index: 0,
            reason: RetryReason::TooShort
        }));
    }

    /// Un micro refusé par macOS s'ouvre quand même et livre des zéros.
    #[test]
    fn a_mic_delivering_only_zeros_is_reported_as_silent() {
        let mut source = Frames(vec![[0.0; FRAME]; 200].into());
        let err = capture(
            &mut source,
            &mut LoudIsSpeech,
            &phrases(),
            None,
            &cfg(),
            &AtomicBool::new(false),
            &Reading::default(),
            &|_| {},
        )
        .unwrap_err();
        assert_eq!(err, EnrollError::MicSilent);
    }

    #[test]
    fn too_much_silence_gives_up() {
        let mut source = Frames(VecDeque::new());
        let err = capture(
            &mut source,
            &mut LoudIsSpeech,
            &phrases(),
            None,
            &cfg(),
            &AtomicBool::new(false),
            &Reading::default(),
            &|_| {},
        )
        .unwrap_err();
        assert_eq!(err, EnrollError::NotEnoughSpeech);
    }

    #[test]
    fn cancel_stops_the_capture() {
        let mut source = Frames(voiced(10).into());
        let err = capture(
            &mut source,
            &mut LoudIsSpeech,
            &phrases(),
            None,
            &cfg(),
            &AtomicBool::new(true),
            &Reading::default(),
            &|_| {},
        )
        .unwrap_err();
        assert_eq!(err, EnrollError::Cancelled);
    }

    #[test]
    fn i_am_done_ends_the_reading_only_with_enough_speech() {
        let reading = Reading::default();
        reading.speech_ms.store(10_000, Ordering::Release);
        assert_eq!(reading.finish(24_000), Err(14_000));
        assert!(!reading.done.load(Ordering::Acquire));
        reading.speech_ms.store(24_000, Ordering::Release);
        assert_eq!(reading.finish(24_000), Ok(()));

        // Ended early: the phrases follow at once, the free speech is what was heard.
        let mut frames = voiced(20);
        frames.extend(quiet(10));
        frames.extend(voiced(40));
        frames.extend(quiet(40));
        frames.extend(voiced(15));
        frames.extend(quiet(40));
        let (log, push) = events();
        let done = Reading::default();
        done.done.store(true, Ordering::Release);
        let captured = capture(
            &mut Frames(frames.into()),
            &mut LoudIsSpeech,
            &phrases(),
            None,
            &cfg(),
            &AtomicBool::new(false),
            &done,
            &|e| push(&log, e),
        )
        .unwrap();
        assert!(captured.free.is_empty());
        assert_eq!(captured.commands.len(), 1);
        assert_eq!(
            log.into_inner().unwrap().last(),
            Some(&EnrollEvent::Captured)
        );
    }

    struct ToneSynth(Vec<String>);
    impl Synth for ToneSynth {
        fn voices(&self) -> Vec<VoiceInfo> {
            Vec::new()
        }
        fn render(&mut self, _text: &str, voice: &str) -> Result<Vec<f32>, VoiceError> {
            self.0.push(voice.to_string());
            if voice == "broken" {
                return Err(VoiceError::Synth("x".into()));
            }
            Ok(vec![0.2; SAMPLE_RATE as usize])
        }
    }

    fn voice(id: &str, lang: &str) -> VoiceInfo {
        VoiceInfo {
            id: id.into(),
            name: id.into(),
            lang: lang.into(),
            quality: VoiceQuality::Default,
        }
    }

    #[test]
    fn impostors_are_rendered_by_installed_voices_french_first() {
        let mut synth = ToneSynth(Vec::new());
        let voices = [
            voice("en1", "en-US"),
            voice("fr1", "fr-FR"),
            voice("broken", "fr-CA"),
            voice("en2", "en-GB"),
        ];
        let phrases = vec!["un".to_string(), "deux".to_string()];
        let clips = impostor_clips(&mut synth, &voices, &phrases, 3);
        assert_eq!(synth.0, ["fr1", "fr1", "broken", "broken", "en1", "en1"]);
        assert_eq!(clips.len(), 4);
    }

    /// Embedder factice : même direction pour tout clip assez long.
    struct SameVoice;
    impl Embedder for SameVoice {
        fn embed(&mut self, _pcm: &[f32]) -> Result<Vec<f32>, VoiceError> {
            let mut v = vec![0.0; EMBEDDING_DIM];
            v[0] = 1.0;
            Ok(v)
        }
    }

    #[test]
    fn profile_needs_enough_free_speech_and_the_test_phrases() {
        let tone = |s: f32| -> Vec<f32> {
            (0..(s * SAMPLE_RATE as f32) as usize)
                .map(|i| 0.3 * (i as f32 * 0.2).sin())
                .collect()
        };
        let captured = Captured {
            free: tone(30.0),
            commands: (0..5).map(|_| tone(2.0)).collect(),
            stops: (0..3).map(|_| tone(0.8)).collect(),
            voiced_threshold: 0.001,
            ..Captured::default()
        };
        let profile = build_profile(&mut SameVoice, &captured, Vec::new()).unwrap();
        assert!(profile.thresholds.is_valid());
        assert!(profile.wake_verifier.is_none());
        // Une « autre voix » que le modèle confond avec le propriétaire : refus, marge nulle.
        assert!(matches!(
            build_profile(&mut SameVoice, &captured, vec![tone(2.0)]),
            Err(EnrollError::Calibration(
                CalibrationError::ThinMargin { .. }
            ))
        ));
        let short = Captured {
            free: tone(5.0),
            ..captured
        };
        assert!(matches!(
            build_profile(&mut SameVoice, &short, Vec::new()),
            Err(EnrollError::Voice(_))
        ));
    }
}
