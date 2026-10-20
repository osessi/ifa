//! Voix de macOS : `AVSpeechSynthesizer.writeUtterance:toBufferCallback:` rend la parole dans
//! des tampons PCM au lieu de la jouer. Aucune autorisation n'est requise.
//!
//! # Fil des callbacks (mesuré, macOS 26)
//!
//! AVFoundation livre les tampons **sur la file principale**, quel que soit le fil (ou la file
//! GCD) qui appelle `writeUtterance` : un fil qui attend ne les reçoit que si le fil principal
//! fait tourner sa boucle. Donc :
//!
//! - `render` s'appelle depuis un autre fil (le moteur vocal) et attend sur un canal ; dans
//!   l'app, le fil principal fait tourner la boucle d'événements et sert la file principale ;
//! - `render` ne doit **jamais** être appelé depuis le fil principal (fil de l'interface, ou
//!   commande Tauri synchrone) : il y attendrait des tampons que seul ce fil peut livrer. Il
//!   refuse aussitôt avec une erreur plutôt que de bloquer l'interface. Faire tourner la boucle
//!   pendant l'attente serait possible mais réentrant (des événements de l'interface seraient
//!   traités au milieu d'un appel) : écarté.
//!
//! La synthèse est terminée au premier tampon vide (signal de fin documenté par Apple ; il en
//! arrive deux). Sans aucun tampon pendant le délai d'inactivité ([`STALL_TIMEOUT`] par défaut :
//! boucle principale arrêtée, démon de synthèse bloqué), `render` échoue au lieu de bloquer.

use super::{Synth, VoiceInfo, VoiceQuality};
use crate::{Resampler, VoiceError};
use block2::RcBlock;
use crossbeam_channel::{unbounded, RecvTimeoutError};
use objc2::rc::{autoreleasepool, Retained};
use objc2_avf_audio::{
    AVAudioBuffer, AVAudioCommonFormat, AVAudioPCMBuffer, AVSpeechBoundary, AVSpeechSynthesisVoice,
    AVSpeechSynthesisVoiceQuality, AVSpeechSynthesizer, AVSpeechUtterance,
};
use objc2_core_audio_types::AudioBufferList;
use objc2_foundation::{NSString, NSThread};
use std::ptr::NonNull;
use std::time::Duration;

/// Sans aucun tampon pendant ce délai, la synthèse est considérée comme bloquée. Le premier
/// rendu d'un processus prend environ 1,2 s (chargement de la voix, mesuré) ; les suivants
/// rendent 6 s de parole en 0,5 s.
const STALL_TIMEOUT: Duration = Duration::from_secs(8);

/// Message du callback de synthèse vers `render`.
enum Chunk {
    /// Échantillons mono (canal 0) au débit `rate`.
    Pcm { rate: u32, samples: Vec<f32> },
    /// Tampon vide : fin de l'énoncé.
    End,
    /// Tampon inattendu (format non PCM, débit nul…).
    Invalid(String),
}

/// Voix de l'OS sur macOS. `render` s'appelle hors du fil principal (voir le module).
#[derive(Debug)]
pub struct MacSynth {
    stall_timeout: Duration,
}

impl Default for MacSynth {
    fn default() -> Self {
        Self::new()
    }
}

impl MacSynth {
    pub fn new() -> Self {
        Self {
            stall_timeout: STALL_TIMEOUT,
        }
    }

    /// Délai sans aucun tampon au-delà duquel `render` échoue (tests : plus court).
    pub fn with_stall_timeout(mut self, timeout: Duration) -> Self {
        self.stall_timeout = timeout;
        self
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

/// Copie le canal 0 d'un tampon de synthèse (flottant 32/64 bits, entier 16/32 bits). Appelé
/// sur la file principale, où AVFoundation livre les tampons.
/// Données du premier tampon d'une liste, si elle en a un (`mBuffers[0]` n'est valide que si
/// `mNumberBuffers > 0`).
fn first_f64_channel(list: &AudioBufferList) -> Option<*const f64> {
    if list.mNumberBuffers == 0 {
        return None;
    }
    let data = list.mBuffers[0].mData as *const f64;
    (!data.is_null()).then_some(data)
}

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
            AVAudioCommonFormat::PCMFormatFloat64 => {
                // Pas d'accesseur dédié : canal 0 = premier tampon de la liste (non entrelacé),
                // ou trames entrelacées espacées de `stride`.
                let Some(data) = first_f64_channel(pcm.audioBufferList().as_ref()) else {
                    return Chunk::Invalid("tampon 64 bits sans données".into());
                };
                (0..frames).map(|i| *data.add(i * stride) as f32).collect()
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
        if NSThread::isMainThread_class() {
            return Err(synth_err(
                "la synthèse ne peut pas être demandée depuis le fil principal (ses tampons y \
                 sont livrés) : l'appeler depuis le fil du moteur vocal",
            ));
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
            let mut collector = Collector::default();
            let result = loop {
                match rx.recv_timeout(self.stall_timeout) {
                    Ok(Chunk::Pcm { rate, samples }) => {
                        if let Err(e) = collector.push(rate, &samples) {
                            break Err(e);
                        }
                    }
                    Ok(Chunk::End) => break collector.finish(),
                    Ok(Chunk::Invalid(msg)) => break Err(synth_err(msg)),
                    Err(RecvTimeoutError::Timeout) => {
                        break Err(synth_err(format!(
                            "synthèse bloquée : aucun tampon depuis {:.1} s",
                            self.stall_timeout.as_secs_f32()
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

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::AllocAnyThread;
    use objc2_avf_audio::AVAudioFormat;

    /// Tampon PCM mono non entrelacé de `samples.len()` trames au format `common`, rempli par
    /// `write(pointeur des données, rang, valeur)`.
    fn buffer(
        common: AVAudioCommonFormat,
        samples: &[f64],
        write: impl Fn(*mut std::ffi::c_void, usize, f64),
    ) -> Retained<AVAudioPCMBuffer> {
        // SAFETY : construction d'objets AVFoundation valides ; écriture dans les
        // `frameCapacity` trames allouées du canal 0.
        unsafe {
            let format = AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
                AVAudioFormat::alloc(),
                common,
                22_050.0,
                1,
                false,
            )
            .unwrap();
            let pcm = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                AVAudioPCMBuffer::alloc(),
                &format,
                samples.len() as u32,
            )
            .unwrap();
            pcm.setFrameLength(samples.len() as u32);
            let data = pcm.audioBufferList().as_ref().mBuffers[0].mData;
            for (i, &v) in samples.iter().enumerate() {
                write(data, i, v);
            }
            pcm
        }
    }

    fn read(pcm: &AVAudioPCMBuffer) -> (u32, Vec<f32>) {
        match read_buffer(pcm) {
            Chunk::Pcm { rate, samples } => (rate, samples),
            Chunk::End => panic!("fin inattendue"),
            Chunk::Invalid(m) => panic!("{m}"),
        }
    }

    #[test]
    fn float64_buffers_are_read() {
        let pcm = buffer(
            AVAudioCommonFormat::PCMFormatFloat64,
            &[0.25, -0.5, 1.0],
            |p, i, v| unsafe { *(p as *mut f64).add(i) = v },
        );
        assert_eq!(read(&pcm), (22_050, vec![0.25, -0.5, 1.0]));
    }

    #[test]
    fn int16_and_float32_buffers_are_read() {
        let pcm = buffer(
            AVAudioCommonFormat::PCMFormatInt16,
            &[0.5, -1.0],
            |p, i, v| unsafe {
                *(p as *mut i16).add(i) = (v * 32_768.0).clamp(-32_768.0, 32_767.0) as i16
            },
        );
        assert_eq!(read(&pcm).1, vec![0.5, -1.0]);
        let pcm = buffer(
            AVAudioCommonFormat::PCMFormatFloat32,
            &[0.125],
            |p, i, v| unsafe { *(p as *mut f32).add(i) = v as f32 },
        );
        assert_eq!(read(&pcm).1, vec![0.125]);
    }

    /// Liste sans tampon : `mBuffers[0]` n'est pas lu (son contenu est indéterminé).
    #[test]
    fn float64_data_requires_a_buffer_in_the_list() {
        use objc2_core_audio_types::AudioBuffer;
        let mut sample = 0.5f64;
        let mut list = AudioBufferList {
            mNumberBuffers: 0,
            mBuffers: [AudioBuffer {
                mNumberChannels: 1,
                mDataByteSize: 8,
                mData: (&raw mut sample).cast(),
            }],
        };
        assert!(first_f64_channel(&list).is_none());
        list.mNumberBuffers = 1;
        assert_eq!(first_f64_channel(&list), Some(&raw const sample));
        list.mBuffers[0].mData = std::ptr::null_mut();
        assert!(first_f64_channel(&list).is_none());
    }

    #[test]
    fn empty_buffer_ends_the_utterance() {
        let pcm = buffer(AVAudioCommonFormat::PCMFormatFloat32, &[], |_, _, _| {});
        assert!(matches!(read_buffer(&pcm), Chunk::End));
    }
}
