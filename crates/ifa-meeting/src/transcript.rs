//! The transcript of a meeting, by speaker: the microphone is the owner (« Vous »), the
//! computer's sound is the others, told apart by the diarizer (« Intervenant 1, 2… »), and Ifa's
//! own voice is labelled so the summary leaves it out. Without the computer's sound, the
//! microphone alone is diarized and the owner is named only when the voiceprint confirms it.
//!
//! Ported from Coucou `windows/src-tauri/src/notes/builder.rs` (`assign`, `lines`,
//! `removing_echo`, `build`, `build_room`) and `notes/mod.rs` (`transcript`).
//!
//! Nothing here writes the transcript to disk: [`finish`] hands it to the encrypted store
//! (the brain's SQLCipher database, through `meeting.ready`) and deletes the audio only once
//! the store said it is written.

use crate::{read_wav, EchoFilter, MeetingError, Recording, Retention, SAMPLE_RATE};
use ifa_voice::{
    split_for_model, transcribe_chunks, Diarizer, Lang, TimedTranscriber, TimedWord, Turn,
    VoiceError, MEETING_PAD_MS, MEETING_SEGMENT_MAX_S,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

/// The owner (shown « Vous »).
pub const ME: &str = "me";
/// Ifa's own voice: shown, never summarised.
pub const IFA: &str = "ifa";
/// Words further apart than this start a new line.
pub const PAUSE: f32 = 1.5;
/// A line never gets longer than this, so the transcript stays readable.
pub const MAX_LINE_SECONDS: f32 = 40.0;
/// Characters of one line at most (a hostile or runaway recogniser output stays bounded).
pub const MAX_LINE_CHARS: usize = 2000;
/// The computer's sound silent this long (exact zeros) is listed as a gap.
pub const GAP_MIN_SECONDS: f32 = 60.0;
/// Fewer words than this on the computer's sound: nobody spoke there, the microphone is the room.
const MIN_SYSTEM_WORDS: usize = 5;
/// A word outside every turn goes to the nearest one closer than this.
const NEAREST_TURN: f32 = 2.0;
/// Speech of one voice handed to the owner check in a room recording.
const OWNER_SAMPLE_SECONDS: f32 = 15.0;
/// Frames of [`EchoFilter::mine_mask`].
const MASK_FRAME: f32 = 0.02;

/// One turn of speech. `speaker` is [`ME`], [`IFA`] or `"p1"`..`"pN"`; times in seconds from
/// the start of the recording.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub speaker: String,
    pub start: f32,
    pub end: f32,
    pub text: String,
}

/// Never prints the words (meeting text stays out of logs).
impl std::fmt::Debug for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Line")
            .field("speaker", &self.speaker)
            .field("start", &self.start)
            .field("end", &self.end)
            .field("chars", &self.text.chars().count())
            .finish()
    }
}

/// Speakers in order (owner first, then the others as they first speak, Ifa last), lines by
/// start time, and the stretches where the computer's sound was missing or silent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub speakers: Vec<String>,
    pub lines: Vec<Line>,
    pub gaps: Vec<(f32, f32)>,
}

impl Transcript {
    /// What the summary reads: Ifa's own voice is not part of the meeting.
    pub fn summary_lines(&self) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(|l| l.speaker != IFA)
    }
}

/// Speaker turns of 16 kHz mono audio. [`Diarizer`] is the real one.
pub trait Diarize {
    fn diarize(&mut self, pcm: &[f32]) -> Result<Vec<Turn>, VoiceError>;
}

impl Diarize for Diarizer {
    fn diarize(&mut self, pcm: &[f32]) -> Result<Vec<Turn>, VoiceError> {
        Diarizer::diarize(self, pcm)
    }
}

/// Is this 16 kHz clip the owner's voice? `Some(true)`: the voiceprint accepts it;
/// `Some(false)`: it is clearly someone else; `None`: no voiceprint, or too short to tell
/// (the caller applies `ifa_voice::verify_segment` with the calibrated threshold).
pub type OwnerCheck<'a> = &'a mut dyn FnMut(&[f32]) -> Option<bool>;

/// A call: the microphone's words are the owner's, except those `mine` (one flag per 20 ms
/// frame, [`EchoFilter::mine_mask`]) marks as the others' echo and those the others' channel
/// also has at the same moment; the computer's words go to the voice the diarizer heard then,
/// or to Ifa during `ifa` (start, end).
pub fn build(
    mic_words: &[TimedWord],
    mine: &[bool],
    system_words: &[TimedWord],
    system_turns: &[Turn],
    ifa: &[(f32, f32)],
) -> Transcript {
    call(mic_words, mine, system_words, system_turns, ifa, &[])
}

/// One recording for everyone (the computer's sound refused, unsupported or silent): the
/// diarizer tells the voices apart, all « Intervenant » until the owner check names one.
pub fn build_room(words: &[TimedWord], turns: &[Turn]) -> Transcript {
    room(words, turns, &[], None)
}

/// Transcribes a finished recording: chunks of at most 20 s (cut at quiet points) padded with
/// 250 ms, the computer's exact silence skipped. Memory stays near one channel plus one model:
/// the channels are read again rather than kept, and `asr` is freed before the diarizer loads.
/// A diarizer that cannot run (missing files, a platform without sherpa-onnx) leaves one voice
/// for the others; a recogniser error fails the transcript and keeps the audio.
pub fn transcribe_recording(
    rec: &Recording,
    asr: &mut dyn TimedTranscriber,
    diar: &mut dyn Diarize,
    lang: Lang,
    mut owner: Option<OwnerCheck>,
) -> Result<Transcript, MeetingError> {
    let seconds = rec.seconds as f32;
    let ifa: Vec<(f32, f32)> = rec
        .ifa_spans
        .iter()
        .map(|&(a, b)| (a as f32, b as f32))
        .collect();
    let mic = read_wav(&rec.mic)?;

    let (mine, gaps) = match &rec.system {
        Some(path) => {
            let system = read_wav(path)?;
            (EchoFilter::mine_mask(&mic, &system), silent_gaps(&system))
        }
        None => (Vec::new(), vec![(0.0, seconds)]),
    };
    let mic_words = words_of(asr, &mic, lang)?;
    let mut mic = Some(mic);

    if let Some(path) = &rec.system {
        // The owner's stretches are checked now, so the microphone is not kept meanwhile.
        let kept = mine_words(&mic_words, &mine);
        let not_owner = match (owner.as_mut(), mic.take()) {
            (Some(check), Some(pcm)) => not_owner_spans(&kept, &pcm, &mut **check),
            _ => Vec::new(),
        };
        let system = read_wav(path)?;
        let words = words_of(asr, &system, lang)?;
        if words.len() >= MIN_SYSTEM_WORDS {
            asr.unload_if_idle(Duration::ZERO);
            let turns = turns_or_one(diar, &system);
            let mut t = call(&mic_words, &mine, &words, &turns, &ifa, &not_owner);
            t.gaps = gaps;
            return Ok(t);
        }
    }

    // A room: the computer played nothing worth transcribing, the microphone is everyone.
    asr.unload_if_idle(Duration::ZERO);
    let mic = match mic {
        Some(pcm) => pcm,
        None => read_wav(&rec.mic)?,
    };
    let turns = turns_or_one(diar, &mic);
    let owner_voice = owner.and_then(|check| owner_voice(&turns, &mic, check));
    let mut t = room(&mic_words, &turns, &ifa, owner_voice);
    t.gaps = gaps;
    Ok(t)
}

/// Hands the transcript to the encrypted store, then applies the retention: with
/// [`Retention::DeleteAfterTranscript`] the audio is deleted once `store` returned `Ok`.
/// A store error keeps the audio (the meeting stays pending and is transcribed again).
pub fn finish(
    rec: &Recording,
    transcript: &Transcript,
    retention: Retention,
    store: impl FnOnce(&Transcript) -> Result<(), String>,
) -> Result<(), MeetingError> {
    store(transcript).map_err(MeetingError::Store)?;
    if retention == Retention::DeleteAfterTranscript {
        for path in std::iter::once(&rec.mic).chain(rec.system.as_ref()) {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
    }
    Ok(())
}

/// Stretches of at least [`GAP_MIN_SECONDS`] where the computer's channel holds only zeros.
pub fn silent_gaps(system: &[f32]) -> Vec<(f32, f32)> {
    let rate = SAMPLE_RATE as f32;
    let min = (GAP_MIN_SECONDS * rate) as usize;
    let mut out = Vec::new();
    let mut run_start = None;
    for (i, &s) in system.iter().chain(std::iter::once(&1.0)).enumerate() {
        match (s == 0.0, run_start) {
            (true, None) => run_start = Some(i),
            (false, Some(start)) => {
                if i - start >= min {
                    out.push((start as f32 / rate, i as f32 / rate));
                }
                run_start = None;
            }
            _ => {}
        }
    }
    out
}

fn words_of(
    asr: &mut dyn TimedTranscriber,
    pcm: &[f32],
    lang: Lang,
) -> Result<Vec<TimedWord>, MeetingError> {
    let chunks: Vec<(usize, &[f32])> = split_for_model(pcm, SAMPLE_RATE, MEETING_SEGMENT_MAX_S)
        .into_iter()
        .filter(|(_, c)| c.iter().any(|&s| s != 0.0))
        .collect();
    transcribe_chunks(asr, &chunks, MEETING_PAD_MS, lang)
        .map_err(|e| MeetingError::Asr(e.to_string()))
}

fn turns_or_one(diar: &mut dyn Diarize, pcm: &[f32]) -> Vec<Turn> {
    // An empty list (too short) or an error: one voice for the whole channel.
    match diar.diarize(pcm) {
        Ok(turns) if !turns.is_empty() => turns,
        _ => vec![Turn {
            speaker: 0,
            start: 0.0,
            end: pcm.len() as f32 / SAMPLE_RATE as f32,
        }],
    }
}

fn mid(w: &TimedWord) -> f32 {
    (w.start + w.end) / 2.0
}

fn inside(t: f32, spans: &[(f32, f32)]) -> bool {
    spans.iter().any(|&(a, b)| t >= a && t <= b)
}

/// The microphone's words the echo mask leaves to the owner (half of their frames or more).
fn mine_words(words: &[TimedWord], mine: &[bool]) -> Vec<TimedWord> {
    if mine.is_empty() {
        return words.to_vec();
    }
    words
        .iter()
        .filter(|w| {
            let a = (w.start / MASK_FRAME) as usize;
            let b = ((w.end / MASK_FRAME).ceil() as usize).max(a + 1);
            let frames = &mine[a.min(mine.len())..b.min(mine.len())];
            frames.is_empty() || 2 * frames.iter().filter(|&&m| m).count() >= frames.len()
        })
        .cloned()
        .collect()
}

fn pcm_between(pcm: &[f32], start: f32, end: f32) -> &[f32] {
    let rate = SAMPLE_RATE as f32;
    let a = ((start * rate) as usize).min(pcm.len());
    let b = ((end * rate) as usize).clamp(a, pcm.len());
    &pcm[a..b]
}

/// The owner's stretches the voiceprint clearly rejects: someone else at the microphone.
fn not_owner_spans(
    kept: &[TimedWord],
    mic: &[f32],
    check: &mut dyn FnMut(&[f32]) -> Option<bool>,
) -> Vec<(f32, f32)> {
    let labelled: Vec<(String, TimedWord)> =
        kept.iter().map(|w| (ME.to_string(), w.clone())).collect();
    lines(&labelled)
        .into_iter()
        .filter(|l| check(pcm_between(mic, l.start, l.end)) == Some(false))
        .map(|l| (l.start, l.end))
        .collect()
}

/// The voice the owner check accepts; with several, the one that speaks most.
fn owner_voice(
    turns: &[Turn],
    mic: &[f32],
    check: &mut dyn FnMut(&[f32]) -> Option<bool>,
) -> Option<u32> {
    let mut voices: Vec<u32> = turns.iter().map(|t| t.speaker).collect();
    voices.sort_unstable();
    voices.dedup();
    let speech = |v: u32| -> f32 {
        turns
            .iter()
            .filter(|t| t.speaker == v)
            .map(|t| t.end - t.start)
            .sum()
    };
    voices
        .into_iter()
        .filter(|&v| {
            let mut clip = Vec::new();
            for t in turns.iter().filter(|t| t.speaker == v) {
                let room = (OWNER_SAMPLE_SECONDS * SAMPLE_RATE as f32) as usize - clip.len();
                let part = pcm_between(mic, t.start, t.end);
                clip.extend_from_slice(&part[..part.len().min(room)]);
                if clip.len() >= (OWNER_SAMPLE_SECONDS * SAMPLE_RATE as f32) as usize {
                    break;
                }
            }
            check(&clip) == Some(true)
        })
        .max_by(|&a, &b| speech(a).total_cmp(&speech(b)))
}

/// The voice speaking at the word's middle (the longest overlap when turns overlap), or the
/// nearest one closer than 2 s.
fn voice_of(w: &TimedWord, turns: &[Turn]) -> Option<u32> {
    let overlap = |t: &Turn| w.end.min(t.end) - w.start.max(t.start);
    let m = mid(w);
    let distance = |t: &Turn| (t.start - m).max(m - t.end).max(0.0);
    turns
        .iter()
        .filter(|t| m >= t.start && m <= t.end)
        .max_by(|a, b| overlap(a).total_cmp(&overlap(b)))
        .or_else(|| {
            turns
                .iter()
                .filter(|t| distance(t) < NEAREST_TURN)
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        })
        .map(|t| t.speaker)
}

fn voice_label(v: Option<u32>) -> String {
    v.map_or_else(|| "voice:?".to_string(), |v| format!("voice:{v}"))
}

fn call(
    mic_words: &[TimedWord],
    mine: &[bool],
    system_words: &[TimedWord],
    system_turns: &[Turn],
    ifa: &[(f32, f32)],
    not_owner: &[(f32, f32)],
) -> Transcript {
    let theirs: Vec<(String, TimedWord)> = system_words
        .iter()
        .map(|w| {
            let who = if inside(mid(w), ifa) {
                IFA.to_string()
            } else {
                voice_label(voice_of(w, system_turns))
            };
            (who, w.clone())
        })
        .collect();
    let kept = mine_words(mic_words, mine);
    let my_lines = lines(
        &kept
            .iter()
            .map(|w| (ME.to_string(), w.clone()))
            .collect::<Vec<_>>(),
    );
    let their_lines = lines(&theirs);
    let echo_free = removing_echo(&my_lines, &their_lines);
    let mut all: Vec<(String, TimedWord)> = kept
        .into_iter()
        .filter(|w| {
            let m = mid(w);
            echo_free.iter().any(|l| m >= l.start && m <= l.end)
        })
        .map(|w| {
            // Ifa's own voice from the speakers, heard by the microphone: never the owner's.
            let who = if inside(mid(&w), ifa) {
                IFA.to_string()
            } else if inside(mid(&w), not_owner) {
                "room".to_string()
            } else {
                ME.to_string()
            };
            (who, w)
        })
        .collect();
    all.extend(theirs);
    assemble(all)
}

fn room(
    words: &[TimedWord],
    turns: &[Turn],
    ifa: &[(f32, f32)],
    owner_voice: Option<u32>,
) -> Transcript {
    let labelled = words
        .iter()
        .map(|w| {
            let voice = voice_of(w, turns);
            let who = if inside(mid(w), ifa) {
                IFA.to_string()
            } else if voice.is_some() && voice == owner_voice {
                ME.to_string()
            } else {
                voice_label(voice)
            };
            (who, w.clone())
        })
        .collect();
    assemble(labelled)
}

/// All words in time order, grouped into lines by speaker turn, the voices numbered p1..pN in
/// the order they first speak.
fn assemble(mut words: Vec<(String, TimedWord)>) -> Transcript {
    words.sort_by(|a, b| a.1.start.total_cmp(&b.1.start));
    let mut out = lines(&words);
    let mut ids: HashMap<String, String> = HashMap::new();
    let mut others = Vec::new();
    for line in &mut out {
        if line.speaker == ME || line.speaker == IFA {
            continue;
        }
        let next = format!("p{}", ids.len() + 1);
        let id = ids.entry(line.speaker.clone()).or_insert_with(|| {
            others.push(next.clone());
            next
        });
        line.speaker = id.clone();
    }
    let has = |s: &str| out.iter().any(|l| l.speaker == s);
    let mut speakers = Vec::new();
    if has(ME) {
        speakers.push(ME.to_string());
    }
    speakers.extend(others);
    if has(IFA) {
        speakers.push(IFA.to_string());
    }
    Transcript {
        speakers,
        lines: out,
        gaps: Vec::new(),
    }
}

/// Words (in time order) into lines. A word joins its speaker's last line when it follows within
/// [`PAUSE`] and nobody else took the floor since: another speaker's line that began while this
/// one was still speaking is overlap and does not close it; one that began after it stopped is a
/// new turn.
fn lines(words: &[(String, TimedWord)]) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    for (speaker, word) in words {
        let text: String = word.text.chars().take(MAX_LINE_CHARS).collect();
        if text.trim().is_empty() {
            continue;
        }
        if let Some(i) = out.iter().rposition(|l| l.speaker == *speaker) {
            let line = &out[i];
            let floor_kept = out[i + 1..].iter().all(|o| o.start < line.end);
            let fits = line.text.chars().count() + 1 + text.chars().count() <= MAX_LINE_CHARS;
            if floor_kept
                && fits
                && word.start - line.end < PAUSE
                && word.end - line.start < MAX_LINE_SECONDS
            {
                let line = &mut out[i];
                line.text.push(' ');
                line.text.push_str(&text);
                line.end = line.end.max(word.end);
                continue;
            }
        }
        out.push(Line {
            speaker: speaker.clone(),
            start: word.start,
            end: word.end,
            text,
        });
    }
    out
}

fn tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect()
}

fn overlaps(a: &Line, b: &Line, margin: f32) -> bool {
    a.start < b.end + margin && b.start < a.end + margin
}

/// A line of the owner whose words the others' channel also has, at the same moment, is their
/// voice heard through the speakers (what the level mask missed).
fn removing_echo(mine: &[Line], others: &[Line]) -> Vec<Line> {
    mine.iter()
        .filter(|line| {
            let words = tokens(&line.text);
            if words.len() < 2 {
                let first = words.first().cloned().unwrap_or_default();
                return !others
                    .iter()
                    .any(|o| overlaps(o, line, 0.8) && tokens(&o.text).contains(&first));
            }
            let near: Vec<String> = others
                .iter()
                .filter(|o| overlaps(o, line, 1.5))
                .flat_map(|o| tokens(&o.text))
                .collect();
            if near.is_empty() {
                return true;
            }
            let shared = words.iter().filter(|w| near.contains(w)).count();
            (shared as f32) / (words.len() as f32) < 0.6
        })
        .cloned()
        .collect()
}
