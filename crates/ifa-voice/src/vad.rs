//! Silero VAD v6.2, segmenteur à hystérésis et chaîne porte → VAD → segments.

use crate::onnx::session_from_bytes;
use crate::{verify_pinned, EnergyGate, ModelPaths, VoiceError, FRAME, SAMPLE_RATE};
use ort::session::Session;
use ort::value::Tensor;
use std::collections::VecDeque;

/// Échantillons de contexte ajoutés devant chaque trame (Silero v6.2 à 16 kHz).
const CONTEXT: usize = 64;
const STATE_LEN: usize = 2 * 128;

/// Source de probabilité de parole par trame ; [`Vad`] en est l'implémentation réelle.
pub trait ProbSource {
    fn prob(&mut self, frame: &[f32]) -> Result<f32, VoiceError>;
    fn reset(&mut self);
}

/// Silero VAD v6.2 : trames de 512 échantillons, contexte de 64, état `[2,1,128]`.
pub struct Vad {
    session: Session,
    state: Vec<f32>,
    context: Vec<f32>,
}

impl Vad {
    /// `init_onnx` doit avoir réussi avant.
    pub fn new(paths: &ModelPaths) -> Result<Self, VoiceError> {
        Ok(Self {
            session: session_from_bytes(&verify_pinned(&paths.silero())?)?,
            state: vec![0.0; STATE_LEN],
            context: vec![0.0; CONTEXT],
        })
    }

    /// Probabilité de parole (0..1) de la trame, qui doit faire exactement [`FRAME`] échantillons.
    pub fn prob(&mut self, frame: &[f32]) -> Result<f32, VoiceError> {
        if frame.len() != FRAME {
            return Err(VoiceError::Onnx(format!(
                "Silero attend {FRAME} échantillons, reçu {}",
                frame.len()
            )));
        }
        let mut input = Vec::with_capacity(CONTEXT + FRAME);
        input.extend_from_slice(&self.context);
        input.extend_from_slice(frame);
        let onnx = |e: ort::Error| VoiceError::Onnx(e.to_string());
        let outputs = self
            .session
            .run(ort::inputs![
                "input" => Tensor::from_array(([1usize, CONTEXT + FRAME], input)).map_err(onnx)?,
                "state" => Tensor::from_array(([2usize, 1, 128], self.state.clone())).map_err(onnx)?,
                "sr" => Tensor::from_array((Vec::<i64>::new(), vec![i64::from(SAMPLE_RATE)])).map_err(onnx)?,
            ])
            .map_err(onnx)?;
        let prob = outputs["output"]
            .try_extract_tensor::<f32>()
            .map_err(onnx)?
            .1[0];
        self.state = outputs["stateN"]
            .try_extract_tensor::<f32>()
            .map_err(onnx)?
            .1
            .to_vec();
        self.context.copy_from_slice(&frame[FRAME - CONTEXT..]);
        Ok(prob)
    }

    /// Remet l'état récurrent et le contexte à zéro (nouvelle prise de parole).
    pub fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }
}

impl ProbSource for Vad {
    fn prob(&mut self, frame: &[f32]) -> Result<f32, VoiceError> {
        Vad::prob(self, frame)
    }
    fn reset(&mut self) {
        Vad::reset(self)
    }
}

/// Réglages du segmenteur.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmenterCfg {
    /// Probabilité au-dessus de laquelle un segment s'ouvre.
    pub open: f32,
    /// Probabilité en dessous de laquelle on compte du silence.
    pub close: f32,
    /// Silence continu qui clôt un segment.
    pub min_silence_ms: u32,
    /// Durée maximale d'un segment ; au-delà il est coupé (`truncated`) et un autre reprend.
    pub max_segment_ms: u32,
    /// Audio d'avant l'ouverture conservé en tête du segment.
    pub pre_roll_ms: u32,
    /// Parole minimale (trames à probabilité ≥ `open`) d'un segment ; en dessous (clic,
    /// claquement), il est jeté.
    pub min_speech_ms: u32,
}

impl Default for SegmenterCfg {
    fn default() -> Self {
        Self {
            open: 0.5,
            close: 0.35,
            min_silence_ms: 250,
            max_segment_ms: 15_000,
            pre_roll_ms: 300,
            min_speech_ms: 250,
        }
    }
}

/// Un énoncé détecté. `pcm` inclut le pré-roll et le silence de clôture. Un segment ne contient
/// jamais moins de [`SegmenterCfg::min_speech_ms`] de parole.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub pcm: Vec<f32>,
    pub start_ms: u64,
    /// Stream position (samples received by the segmenter) of `pcm[0]`.
    pub start_sample: u64,
    pub truncated: bool,
    /// Durée des trames de parole (probabilité ≥ seuil d'ouverture) du segment.
    pub speech_ms: u64,
    /// Start of the first speech frame (probability ≥ the opening threshold), in samples of
    /// `pcm`.
    pub speech_start: usize,
    /// End of the last speech frame, in samples of `pcm` (at most `pcm.len()`).
    pub speech_end: usize,
}

impl Segment {
    /// A segment whose whole `pcm` is speech, at stream position 0 (push-to-talk, tests).
    pub fn whole(pcm: Vec<f32>, truncated: bool) -> Self {
        let len = pcm.len();
        Self {
            pcm,
            start_ms: 0,
            start_sample: 0,
            truncated,
            speech_ms: len as u64 * 1000 / u64::from(SAMPLE_RATE),
            speech_start: 0,
            speech_end: len,
        }
    }
}

/// Découpe un flux de trames en segments d'après les probabilités de parole.
pub struct Segmenter {
    cfg: SegmenterCfg,
    pre_roll: VecDeque<Vec<f32>>,
    pre_roll_samples: usize,
    pcm: Vec<f32>,
    in_speech: bool,
    silence_samples: usize,
    /// Échantillons de parole du segment en cours.
    speech_samples: usize,
    /// Speech bounds of the current segment, in samples of `pcm` (see [`Segment`]).
    speech_start: Option<usize>,
    speech_end: usize,
    /// Échantillons déjà reçus avant la trame courante.
    seen: u64,
    start_sample: u64,
}

fn samples(ms: u32) -> usize {
    ms as usize * SAMPLE_RATE as usize / 1000
}

impl Segmenter {
    pub fn new(cfg: SegmenterCfg) -> Self {
        Self {
            cfg,
            pre_roll: VecDeque::new(),
            pre_roll_samples: 0,
            pcm: Vec::new(),
            in_speech: false,
            silence_samples: 0,
            speech_samples: 0,
            speech_start: None,
            speech_end: 0,
            seen: 0,
            start_sample: 0,
        }
    }

    /// Ajoute une trame et sa probabilité ; renvoie un segment quand il se termine.
    pub fn push(&mut self, frame: &[f32], prob: f32) -> Option<Segment> {
        let frame_start = self.seen;
        self.seen += frame.len() as u64;
        let speech = prob >= self.cfg.open;

        if !self.in_speech {
            if prob >= self.cfg.open {
                self.in_speech = true;
                self.silence_samples = 0;
                self.pcm = self.pre_roll.drain(..).flatten().collect();
                self.pre_roll_samples = 0;
                self.start_sample = frame_start - self.pcm.len() as u64;
                self.speech_start = Some(self.pcm.len());
                self.pcm.extend_from_slice(frame);
                self.speech_end = self.pcm.len();
                self.speech_samples = frame.len();
            } else {
                self.pre_roll.push_back(frame.to_vec());
                self.pre_roll_samples += frame.len();
                self.trim_pre_roll();
                return None;
            }
        } else {
            self.pcm.extend_from_slice(frame);
            if speech {
                self.speech_samples += frame.len();
                self.speech_end = self.pcm.len();
                self.speech_start
                    .get_or_insert(self.pcm.len() - frame.len());
            }
            if prob < self.cfg.close {
                self.silence_samples += frame.len();
            } else {
                self.silence_samples = 0;
            }
        }

        let max = samples(self.cfg.max_segment_ms);
        if self.pcm.len() >= max {
            let rest = self.pcm.split_off(max);
            let pcm = std::mem::replace(&mut self.pcm, rest);
            let segment = self.finish(pcm, true);
            self.start_sample += max as u64;
            // The next segment starts in the middle of this frame: its speech bounds start
            // over (same rule as `segment_stream` in tools/wakeword).
            self.speech_end = self.speech_end.saturating_sub(max);
            return segment;
        }
        if self.silence_samples >= samples(self.cfg.min_silence_ms) {
            self.in_speech = false;
            let pcm = std::mem::take(&mut self.pcm);
            return self.finish(pcm, false);
        }
        None
    }

    /// Clôt le segment courant ; le jette s'il contient trop peu de parole.
    fn finish(&mut self, pcm: Vec<f32>, truncated: bool) -> Option<Segment> {
        let speech_samples = std::mem::take(&mut self.speech_samples);
        let speech_start = self.speech_start.take();
        if speech_samples < samples(self.cfg.min_speech_ms) {
            return None;
        }
        let speech_start = speech_start?;
        Some(Segment {
            speech_end: self.speech_end.min(pcm.len()),
            speech_start,
            pcm,
            start_ms: self.start_sample * 1000 / u64::from(SAMPLE_RATE),
            start_sample: self.start_sample,
            truncated,
            speech_ms: speech_samples as u64 * 1000 / u64::from(SAMPLE_RATE),
        })
    }
}

impl Segmenter {
    /// Garde au plus [`SegmenterCfg::pre_roll_ms`] d'audio (arrondi à la trame supérieure).
    fn trim_pre_roll(&mut self) {
        let max = samples(self.cfg.pre_roll_ms);
        while let Some(front) = self.pre_roll.front() {
            if self.pre_roll_samples - front.len() < max {
                break;
            }
            self.pre_roll_samples -= front.len();
            self.pre_roll.pop_front();
        }
    }

    /// Change le pré-roll des segments suivants (effet immédiat sur l'audio déjà gardé).
    pub fn set_pre_roll_ms(&mut self, ms: u32) {
        self.cfg.pre_roll_ms = ms;
        self.trim_pre_roll();
    }

    /// Un segment est-il ouvert (parole en cours) ?
    pub fn in_speech(&self) -> bool {
        self.in_speech
    }

    /// Abandonne le segment en cours et le pré-roll (le pousser-pour-parler prend la main).
    pub fn discard(&mut self) {
        self.in_speech = false;
        self.silence_samples = 0;
        self.speech_samples = 0;
        self.speech_start = None;
        self.speech_end = 0;
        self.pcm.clear();
        self.pre_roll.clear();
        self.pre_roll_samples = 0;
    }

    /// Fin de flux : émet le segment en cours (non tronqué), s'il y en a un et s'il contient
    /// assez de parole.
    pub fn flush(&mut self) -> Option<Segment> {
        if !self.in_speech {
            return None;
        }
        self.in_speech = false;
        self.silence_samples = 0;
        let pcm = std::mem::take(&mut self.pcm);
        self.finish(pcm, false)
    }
}

/// Chaîne complète : porte d'énergie, puis VAD (seulement porte ouverte), puis segmenteur.
///
/// Outil d'essai et de mesure (tests d'intégration sur les fixtures) : le moteur assemble ces
/// briques lui-même et ne l'utilise pas.
#[doc(hidden)]
pub struct VadPipeline<P: ProbSource = Vad> {
    gate: EnergyGate,
    vad: P,
    segmenter: Segmenter,
    gate_was_open: bool,
}

impl VadPipeline<Vad> {
    pub fn new(paths: &ModelPaths) -> Result<Self, VoiceError> {
        Ok(Self::with_prob_source(Vad::new(paths)?))
    }
}

impl<P: ProbSource> VadPipeline<P> {
    /// Branche une autre source de probabilités (tests).
    pub fn with_prob_source(vad: P) -> Self {
        Self {
            gate: EnergyGate::new(),
            vad,
            segmenter: Segmenter::new(SegmenterCfg::default()),
            gate_was_open: false,
        }
    }

    /// Traite une trame de [`FRAME`] échantillons. Porte fermée, le VAD n'est pas appelé et
    /// le segmenteur reçoit une probabilité nulle.
    pub fn push(&mut self, frame: &[f32]) -> Result<Option<Segment>, VoiceError> {
        let open = self.gate.open(frame);
        let prob = if open {
            if !self.gate_was_open {
                self.vad.reset();
            }
            self.vad.prob(frame)?
        } else {
            0.0
        };
        self.gate_was_open = open;
        Ok(self.segmenter.push(frame, prob))
    }

    /// Fin de flux : émet le segment en cours.
    pub fn flush(&mut self) -> Option<Segment> {
        self.segmenter.flush()
    }

    /// Accès à la source de probabilités (compteur d'appels dans les tests).
    pub fn prob_source(&self) -> &P {
        &self.vad
    }

    /// État de la dernière trame : la porte est-elle ouverte ?
    pub fn gate_open(&self) -> bool {
        self.gate_was_open
    }
}
