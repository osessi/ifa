//! Voix de macOS : `AVSpeechSynthesizer.writeUtterance:toBufferCallback:` rend la parole dans
//! des tampons PCM au lieu de la jouer. Aucune autorisation n'est requise.
//!
//! # Fil des callbacks (mesuré, macOS 26)
//!
//! AVFoundation livre les tampons **sur la file principale**, quel que soit le fil (ou la file
//! GCD) qui appelle `writeUtterance` : un fil qui attend ne les reçoit que si le fil principal
//! fait tourner sa boucle. Donc :
//!
//! - appelé depuis un autre fil (le moteur vocal), `render` attend sur un canal ; dans l'app,
//!   le fil principal fait tourner la boucle d'événements et sert la file principale ;
//! - appelé depuis le fil principal, `render` fait lui-même tourner la boucle principale
//!   pendant l'attente, sinon il se bloquerait lui-même.
//!
//! La synthèse est terminée au premier tampon vide (signal de fin documenté par Apple ; il en
//! arrive deux). Sans aucun tampon pendant [`STALL_TIMEOUT`] (boucle principale arrêtée,
//! démon de synthèse bloqué), `render` échoue au lieu de bloquer.

use super::{Synth, VoiceInfo, VoiceQuality};
use crate::{Resampler, VoiceError};
use block2::RcBlock;
use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, TryRecvError};
use objc2::rc::{autoreleasepool, Retained};
use objc2_avf_audio::{
    AVAudioBuffer, AVAudioCommonFormat, AVAudioPCMBuffer, AVSpeechBoundary, AVSpeechSynthesisVoice,
    AVSpeechSynthesisVoiceQuality, AVSpeechSynthesizer, AVSpeechUtterance,
};
use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRunLoop};
use objc2_foundation::{NSString, NSThread};
use std::ptr::NonNull;
use std::time::{Duration, Instant};

/// Sans aucun tampon pendant ce délai, la synthèse est considérée comme bloquée. Le premier
/// rendu d'un processus prend environ 1,2 s (chargement de la voix, mesuré) ; les suivants
/// rendent 6 s de parole en 0,5 s.
const STALL_TIMEOUT: Duration = Duration::from_secs(8);
/// Tranche de boucle principale exécutée entre deux vérifications du canal (fil principal).
const MAIN_LOOP_SLICE: f64 = 0.01;

/// Message du callback de synthèse vers `render`.
enum Chunk {
    /// Échantillons mono (canal 0) au débit `rate`.
    Pcm { rate: u32, samples: Vec<f32> },
    /// Tampon vide : fin de l'énoncé.
    End,
    /// Tampon inattendu (format non PCM, débit nul…).
    Invalid(String),
}

/// Voix de l'OS sur macOS.
#[derive(Debug, Default)]
pub struct MacSynth;

impl MacSynth {
    pub fn new() -> Self {
        Self
    }
}

fn quality(q: AVSpeechSynthesisVoiceQuality) -> VoiceQuality {
    match q {
        AVSpeechSynthesisVoiceQuality::Premium => VoiceQuality::Premium,
        AVSpeechSynthesisVoiceQuality::Enhanced => VoiceQuality::Enhanced,
        _ => VoiceQuality::Default,
    }
}

fn synth_err(msg: impl Into<String>) -> VoiceError {
    VoiceError::Synth(msg.into())
}

/// Copie le canal 0 d'un tampon de synthèse. Appelé sur la file d'AVFoundation.
fn read_buffer(buffer: &AVAudioBuffer) -> Chunk {
    let Some(pcm) = buffer.downcast_ref::<AVAudioPCMBuffer>() else {
        return Chunk::Invalid("tampon de synthèse non PCM".into());
    };
    // SAFETY : accesseurs en lecture d'un AVAudioPCMBuffer valide pendant le callback ; les
    // pointeurs de canal désignent `frameLength` échantillons espacés de `stride`.
    unsafe {
        let frames = pcm.frameLength() as usize;
        if frames == 0 {
            return Chunk::End;
        }
        let format = pcm.format();
        let rate = format.sampleRate();
        if !(rate.is_finite() && rate >= 1.0) {
            return Chunk::Invalid(format!("débit de synthèse invalide : {rate}"));
        }
        let rate = rate.round() as u32;
        let stride = pcm.stride().max(1);
        let samples: Vec<f32> = match format.commonFormat() {
            AVAudioCommonFormat::PCMFormatFloat32 => {
                let channels = pcm.floatChannelData();
                if channels.is_null() {
                    return Chunk::Invalid("tampon flottant sans données".into());
                }
                let p = (*channels).as_ptr();
                (0..frames).map(|i| *p.add(i * stride)).collect()
            }
            AVAudioCommonFormat::PCMFormatInt16 => {
                let channels = pcm.int16ChannelData();
                if channels.is_null() {
                    return Chunk::Invalid("tampon 16 bits sans données".into());
                }
                let p = (*channels).as_ptr();
                (0..frames)
                    .map(|i| f32::from(*p.add(i * stride)) / 32_768.0)
                    .collect()
            }
            AVAudioCommonFormat::PCMFormatInt32 => {
                let channels = pcm.int32ChannelData();
                if channels.is_null() {
                    return Chunk::Invalid("tampon 32 bits sans données".into());
                }
                let p = (*channels).as_ptr();
                (0..frames)
                    .map(|i| *p.add(i * stride) as f32 / 2_147_483_648.0)
                    .collect()
            }
            other => {
                return Chunk::Invalid(format!("format de synthèse non pris en charge : {other:?}"))
            }
        };
        Chunk::Pcm { rate, samples }
    }
}

/// Convertit les morceaux reçus en 16 kHz mono ; un changement de débit en cours d'énoncé
/// vide le rééchantillonneur courant et en ouvre un nouveau.
#[derive(Default)]
struct Collector {
    out: Vec<f32>,
    current: Option<(u32, Resampler)>,
}

impl Collector {
    fn push(&mut self, rate: u32, samples: &[f32]) -> Result<(), VoiceError> {
        match &mut self.current {
            Some((r, _)) if *r == rate => {}
            _ => {
                self.flush()?;
                self.current = Some((rate, Resampler::new(rate)?));
            }
        }
        let (_, resampler) = self.current.as_mut().expect("rééchantillonneur ouvert");
        resampler.process(samples, &mut self.out)
    }

    fn flush(&mut self) -> Result<(), VoiceError> {
        if let Some((_, mut resampler)) = self.current.take() {
            resampler.finish(&mut self.out)?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<f32>, VoiceError> {
        self.flush()?;
        for s in &mut self.out {
            *s = s.clamp(-1.0, 1.0);
        }
        Ok(self.out)
    }
}

/// Prochain morceau de synthèse, ou `Timeout` après [`STALL_TIMEOUT`] sans rien recevoir.
fn next_chunk(rx: &Receiver<Chunk>, on_main: bool) -> Result<Chunk, RecvTimeoutError> {
    if !on_main {
        return rx.recv_timeout(STALL_TIMEOUT);
    }
    let deadline = Instant::now() + STALL_TIMEOUT;
    loop {
        match rx.try_recv() {
            Ok(chunk) => return Ok(chunk),
            Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
            Err(TryRecvError::Empty) if Instant::now() >= deadline => {
                return Err(RecvTimeoutError::Timeout)
            }
            Err(TryRecvError::Empty) => {
                // Sert la file principale, où AVFoundation livre les tampons.
                // SAFETY : lecture d'une constante CoreFoundation.
                let mode = unsafe { kCFRunLoopDefaultMode };
                CFRunLoop::run_in_mode(mode, MAIN_LOOP_SLICE, true);
            }
        }
    }
}

/// Voix demandée, ou la meilleure voix française si `voice_id` est vide.
fn find_voice(voice_id: &str) -> Result<Retained<AVSpeechSynthesisVoice>, VoiceError> {
    let id = if voice_id.is_empty() {
        let voices = list_voices();
        super::default_voice(&voices)
            .map(|v| v.id.clone())
            .ok_or_else(|| synth_err("aucune voix française installée"))?
    } else {
        voice_id.to_owned()
    };
    // SAFETY : appel de classe sans précondition.
    unsafe { AVSpeechSynthesisVoice::voiceWithIdentifier(&NSString::from_str(&id)) }
        .ok_or_else(|| synth_err(format!("voix introuvable : {id}")))
}

fn list_voices() -> Vec<VoiceInfo> {
    autoreleasepool(|_| {
        // SAFETY : appels de lecture sans précondition sur des objets valides.
        unsafe {
            AVSpeechSynthesisVoice::speechVoices()
                .iter()
                .map(|v| VoiceInfo {
                    id: v.identifier().to_string(),
                    name: v.name().to_string(),
                    lang: v.language().to_string(),
                    quality: quality(v.quality()),
                })
                .collect()
        }
    })
}

impl Synth for MacSynth {
    fn voices(&self) -> Vec<VoiceInfo> {
        list_voices()
    }

    fn render(&mut self, text: &str, voice_id: &str) -> Result<Vec<f32>, VoiceError> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        autoreleasepool(|_| {
            let voice = find_voice(voice_id)?;
            let (tx, rx) = unbounded::<Chunk>();
            let callback = RcBlock::new(move |buffer: NonNull<AVAudioBuffer>| {
                // SAFETY : AVFoundation passe un tampon valide pendant toute la durée de l'appel.
                let chunk = read_buffer(unsafe { buffer.as_ref() });
                // `render` a pu abandonner (délai dépassé) : l'envoi échoue sans conséquence.
                let _ = tx.send(chunk);
            });
            // Le synthétiseur est créé pour chaque rendu : il reste vivant jusqu'au dernier
            // tampon (il est libéré à la fin de cette fonction) et `MacSynth` reste `Send`.
            // SAFETY : objets valides ; le bloc est retenu par AVFoundation le temps de la
            // synthèse (copie interne), et `callback` vit au moins jusqu'à la fin du rendu.
            let synthesizer = unsafe {
                let utterance =
                    AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str(text));
                utterance.setVoice(Some(&voice));
                let synthesizer = AVSpeechSynthesizer::new();
                synthesizer.writeUtterance_toBufferCallback(&utterance, RcBlock::as_ptr(&callback));
                synthesizer
            };
            let on_main = NSThread::isMainThread_class();
            let mut collector = Collector::default();
            let result = loop {
                match next_chunk(&rx, on_main) {
                    Ok(Chunk::Pcm { rate, samples }) => {
                        if let Err(e) = collector.push(rate, &samples) {
                            break Err(e);
                        }
                    }
                    Ok(Chunk::End) => break collector.finish(),
                    Ok(Chunk::Invalid(msg)) => break Err(synth_err(msg)),
                    Err(RecvTimeoutError::Timeout) => {
                        break Err(synth_err(format!(
                            "synthèse bloquée : aucun tampon depuis {} s",
                            STALL_TIMEOUT.as_secs()
                        )))
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        break Err(synth_err("la synthèse s'est interrompue"))
                    }
                }
            };
            if result.is_err() {
                // SAFETY : appel sans précondition ; arrête une synthèse éventuellement en cours.
                unsafe {
                    synthesizer.stopSpeakingAtBoundary(AVSpeechBoundary::Immediate);
                }
            }
            result
        })
    }
}
