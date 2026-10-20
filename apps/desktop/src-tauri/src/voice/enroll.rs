//! Enrôlement : 30 s de parole libre (comptées par le VAD), puis les phrases d'essai de la
//! calibration, chacune enregistrée à part ; enfin empreinte, calibration et voix étrangères.

use std::sync::atomic::{AtomicBool, Ordering};

use ifa_voice::calibration::{
    calibrate, one_breath_mixes, CalibrationError, CalibrationInput, VoiceProfile,
};
use ifa_voice::tts::{Synth, VoiceInfo};
use ifa_voice::{
    enroll, AudioSource, Embedder, EnergyGate, ProbSource, Segmenter, SegmenterCfg, VoiceError,
    FRAME, MIN_ACCEPT_MS, MIN_EMBED_SAMPLES, SAMPLE_RATE,
};
use serde::{Deserialize, Serialize};

/// Durée d'une trame en millisecondes.
const FRAME_MS: u64 = (FRAME as u64 * 1000) / SAMPLE_RATE as u64;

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

/// Pourquoi une phrase est redemandée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RetryReason {
    TooShort,
}

/// Événement de l'enrôlement (événement Tauri `voice-enroll`). Miroir TypeScript :
/// `apps/desktop/src/voice/Enroll.tsx`.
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

/// Capture la parole libre puis chaque phrase. Bloquant (fil de l'enrôlement) ; `cancel` est
/// lu à chaque trame.
pub fn capture(
    source: &mut dyn AudioSource,
    vad: &mut dyn ProbSource,
    phrases: &[Phrase],
    cfg: &EnrollCfg,
    cancel: &AtomicBool,
    emit: &dyn Fn(EnrollEvent),
) -> Result<Captured, EnrollError> {
    let mut captured = Captured::default();
    // Même bruit de fond que la porte du moteur : seuil de voisement de la calibration.
    let mut gate = EnergyGate::new();
    let mut speech_ms = 0u64;
    let mut elapsed_ms = 0u64;
    let mut heard_anything = false;
    let close = cfg.phrases.close;
    emit(EnrollEvent::Progress {
        speech_ms: 0,
        target_ms: cfg.target_speech_ms,
    });
    while speech_ms < cfg.target_speech_ms {
        if cancel.load(Ordering::Acquire) {
            return Err(EnrollError::Cancelled);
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
        let prob = vad.prob(&frame)?;
        // Les trames proches de la parole sont gardées (fins de mots), les longs silences non.
        if prob >= close {
            captured.free.extend_from_slice(&frame);
        }
        if prob >= cfg.speech_prob {
            speech_ms += FRAME_MS;
            if (speech_ms / FRAME_MS).is_multiple_of(8) || speech_ms >= cfg.target_speech_ms {
                emit(EnrollEvent::Progress {
                    speech_ms: speech_ms.min(cfg.target_speech_ms),
                    target_ms: cfg.target_speech_ms,
                });
            }
        }
    }

    let total = phrases.len();
    for (index, phrase) in phrases.iter().enumerate() {
        emit(EnrollEvent::Phrase {
            index,
            total,
            text: phrase.text.clone(),
        });
        vad.reset();
        let mut segmenter = Segmenter::new(cfg.phrases);
        let mut waited_ms = 0u64;
        let pcm = loop {
            if cancel.load(Ordering::Acquire) {
                return Err(EnrollError::Cancelled);
            }
            let frame = next(source, &mut gate)?;
            waited_ms += FRAME_MS;
            if waited_ms > cfg.phrase_timeout_ms {
                return Err(EnrollError::PhraseTimeout(index));
            }
            let prob = vad.prob(&frame)?;
            let Some(segment) = segmenter.push(&frame, prob) else {
                continue;
            };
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
            waited_ms = 0;
        };
        match phrase.kind {
            PhraseKind::Command => captured.commands.push(pcm),
            PhraseKind::Stop => captured.stops.push(pcm),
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
    Ok(VoiceProfile {
        print,
        thresholds: calibration.thresholds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_voice::speaker::EMBEDDING_DIM;
    use ifa_voice::tts::VoiceQuality;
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
            &cfg(),
            &AtomicBool::new(false),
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
            &cfg(),
            &AtomicBool::new(false),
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
            &cfg(),
            &AtomicBool::new(false),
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
            &cfg(),
            &AtomicBool::new(false),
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
            &cfg(),
            &AtomicBool::new(true),
            &|_| {},
        )
        .unwrap_err();
        assert_eq!(err, EnrollError::Cancelled);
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
        };
        let profile = build_profile(&mut SameVoice, &captured, Vec::new()).unwrap();
        assert!(profile.thresholds.is_valid());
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
