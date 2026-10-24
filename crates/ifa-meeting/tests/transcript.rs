//! Transcript by speaker with synthetic words, turns and recordings: no model is loaded.

use ifa_meeting::{
    build, build_room, finish, silent_gaps, transcribe_recording, Diarize, MeetingError, Recording,
    Retention, SystemAudio, Transcript, WavWriter, IFA, ME, SAMPLE_RATE,
};
use ifa_voice::{Lang, TimedTranscriber, TimedWord, Turn, VoiceError};
use std::path::Path;

fn w(text: &str, start: f32, end: f32) -> TimedWord {
    TimedWord {
        text: text.into(),
        start,
        end,
    }
}

fn t(speaker: u32, start: f32, end: f32) -> Turn {
    Turn {
        speaker,
        start,
        end,
    }
}

fn who(tr: &Transcript) -> Vec<&str> {
    tr.lines.iter().map(|l| l.speaker.as_str()).collect()
}

fn texts(tr: &Transcript) -> Vec<&str> {
    tr.lines.iter().map(|l| l.text.as_str()).collect()
}

#[test]
fn mic_is_me_system_is_others() {
    let mic = [w("bonjour", 0.0, 0.4), w("Koffi", 0.5, 0.9)];
    let system = [w("salut", 3.0, 3.4), w("Awa", 3.5, 3.9), w("oui", 8.0, 8.3)];
    let turns = [t(7, 2.8, 4.0), t(2, 7.8, 8.5)];
    let tr = build(&mic, &[], &system, &turns, &[]);
    assert_eq!(who(&tr), ["me", "p1", "p2"]);
    assert_eq!(texts(&tr), ["bonjour Koffi", "salut Awa", "oui"]);
    assert_eq!(tr.speakers, ["me", "p1", "p2"]);
    assert!(tr.gaps.is_empty());
}

#[test]
fn echoed_words_removed_from_me() {
    // The others' words come back through the speakers into the microphone, 300 ms late.
    let system = [
        w("on", 1.0, 1.1),
        w("se", 1.2, 1.3),
        w("voit", 1.4, 1.6),
        w("demain", 1.7, 2.0),
    ];
    let mic: Vec<TimedWord> = system
        .iter()
        .map(|x| w(&x.text, x.start + 0.3, x.end + 0.3))
        .chain([w("parfait", 10.0, 10.4)])
        .collect();
    let tr = build(&mic, &[], &system, &[t(0, 0.9, 2.1)], &[]);
    assert_eq!(who(&tr), ["p1", "me"]);
    assert_eq!(texts(&tr), ["on se voit demain", "parfait"]);
}

#[test]
fn echo_mask_drops_frames_that_are_not_mine() {
    // 20 ms frames: 0..1 s the others' echo (not mine), 1..2 s the owner.
    let mine: Vec<bool> = (0..100).map(|f| f >= 50).collect();
    let mic = [w("écho", 0.2, 0.6), w("moi", 1.2, 1.6)];
    let tr = build(&mic, &mine, &[], &[], &[]);
    assert_eq!(texts(&tr), ["moi"]);
}

#[test]
fn lines_merge_same_speaker_within_1500ms() {
    let mic = [
        w("bonjour", 0.0, 0.4),
        w("à", 1.6, 1.7),
        w("tous", 1.8, 2.0),
        w("alors", 3.6, 3.9),
    ];
    let tr = build(&mic, &[], &[], &[], &[]);
    assert_eq!(texts(&tr), ["bonjour à tous", "alors"]);
    assert_eq!((tr.lines[0].start, tr.lines[0].end), (0.0, 2.0));
}

#[test]
fn a_reply_between_two_words_is_a_new_turn() {
    // « Tu viens ? » — « Oui » — « Super »: three turns, in order.
    let mic = [
        w("tu", 0.0, 0.2),
        w("viens", 0.3, 0.6),
        w("super", 1.5, 1.9),
    ];
    let system = [w("oui", 0.9, 1.1)];
    let tr = build(&mic, &[], &system, &[t(0, 0.8, 1.2)], &[]);
    assert_eq!(texts(&tr), ["tu viens", "oui", "super"]);
    assert_eq!(who(&tr), ["me", "p1", "me"]);
}

#[test]
fn overlapping_speech_keeps_both_lines_whole() {
    // The other starts while the owner is still speaking: cross-talk, not a new turn.
    let mic = [w("je", 0.0, 0.3), w("pense", 0.3, 0.8), w("que", 0.8, 1.2)];
    let system = [w("attends", 0.5, 1.0), w("non", 1.0, 1.3)];
    let tr = build(&mic, &[], &system, &[t(0, 0.4, 1.4)], &[]);
    assert_eq!(texts(&tr), ["je pense que", "attends non"]);
    assert_eq!(who(&tr), ["me", "p1"]);
}

#[test]
fn line_text_bounded_2000_chars() {
    let long = "a".repeat(5000);
    let mic: Vec<TimedWord> = (0..600)
        .map(|i| w("mot", i as f32 * 0.05, i as f32 * 0.05 + 0.04))
        .chain([w(&long, 40.0, 40.1)])
        .collect();
    let tr = build(&mic, &[], &[], &[], &[]);
    assert!(tr.lines.iter().all(|l| l.text.chars().count() <= 2000));
    assert!(tr.lines.len() >= 2);
    assert!(tr.lines.iter().all(|l| l.end - l.start <= 40.0));
}

#[test]
fn room_mode_labels_p1_p2() {
    let words = [
        w("bonjour", 0.0, 0.4),
        w("salut", 2.0, 2.4),
        w("ça va", 4.0, 4.4),
    ];
    let turns = [t(5, 0.0, 1.0), t(3, 1.8, 2.6), t(5, 3.8, 4.6)];
    let tr = build_room(&words, &turns);
    assert_eq!(who(&tr), ["p1", "p2", "p1"]);
    assert_eq!(tr.speakers, ["p1", "p2"]);
    assert!(!tr.speakers.iter().any(|s| s == ME));
}

#[test]
fn words_outside_turns_go_to_the_nearest_voice() {
    let words = [w("hé", 0.0, 0.2), w("loin", 30.0, 30.2)];
    let tr = build_room(&words, &[t(0, 0.5, 1.0), t(1, 10.0, 11.0)]);
    // « loin » is 19 s from any turn: an unknown voice, still not the owner.
    assert_eq!(who(&tr), ["p1", "p2"]);
}

#[test]
fn ifa_voice_labelled_and_left_out_of_summary() {
    let mic = [w("Ifa", 0.0, 0.3), w("résume", 0.4, 0.8)];
    let system = [
        w("voici", 2.0, 2.3),
        w("le", 2.4, 2.5),
        w("point", 2.6, 2.9),
        w("merci", 6.0, 6.3),
    ];
    let tr = build(&mic, &[], &system, &[t(0, 0.0, 10.0)], &[(1.8, 3.0)]);
    assert_eq!(who(&tr), ["me", IFA, "p1"]);
    assert_eq!(tr.speakers, ["me", "p1", IFA]);
    let summary: Vec<&str> = tr.summary_lines().map(|l| l.text.as_str()).collect();
    assert_eq!(summary, ["Ifa résume", "merci"]);
}

#[test]
fn ifa_voice_heard_by_the_microphone_is_never_the_owner() {
    // Ifa speaks through the speakers: the microphone hears it too, worded a bit differently.
    let mic = [
        w("bonjour", 0.0, 0.4),
        w("voilà", 2.05, 2.35),
        w("le", 2.45, 2.55),
        w("poing", 2.65, 2.95),
    ];
    let system = [
        w("voici", 2.0, 2.3),
        w("le", 2.4, 2.5),
        w("point", 2.6, 2.9),
        w("merci", 6.0, 6.3),
        w("à", 6.4, 6.5),
        w("tous", 6.6, 6.9),
    ];
    let ifa = [(1.8, 3.0)];
    let tr = build(&mic, &[], &system, &[t(0, 0.0, 10.0)], &ifa);
    for l in &tr.lines {
        let during_ifa = l.start >= 1.8 && l.end <= 3.0;
        assert_eq!(
            l.speaker == IFA,
            during_ifa,
            "{:?}",
            (&l.speaker, l.start, l.end)
        );
    }
    let summary: Vec<&str> = tr.summary_lines().map(|l| l.text.as_str()).collect();
    assert_eq!(summary, ["bonjour", "merci à tous"]);
}

#[test]
fn gaps_listed_when_system_silent() {
    let rate = SAMPLE_RATE as usize;
    let mut system = vec![0.1f32; 10 * rate];
    system.extend(vec![0.0; 70 * rate]);
    system.extend(vec![0.1; 5 * rate]);
    system.extend(vec![0.0; 30 * rate]); // too short to be a gap
    let gaps = silent_gaps(&system);
    assert_eq!(gaps.len(), 1);
    assert!((gaps[0].0 - 10.0).abs() < 0.01 && (gaps[0].1 - 80.0).abs() < 0.01);
    // Trailing silence counts too.
    assert_eq!(silent_gaps(&vec![0.0; 61 * rate]).len(), 1);
}

#[test]
fn line_debug_hides_the_words_and_json_round_trips() {
    let tr = build(&[w("secret", 0.0, 0.5)], &[], &[], &[], &[]);
    assert!(!format!("{tr:?}").contains("secret"));
    let json = serde_json::to_string(&tr).unwrap();
    assert_eq!(serde_json::from_str::<Transcript>(&json).unwrap(), tr);
}

// ---- Whole recordings, with a fake recogniser and diarizer ----

/// One word per burst of sound; the word and the voice come from the burst's amplitude.
const NAMES: [&str; 6] = ["", "awa", "koffi", "yao", "ifa", "kodjo"];

fn bursts(pcm: &[f32]) -> Vec<(f32, f32, usize)> {
    let block = SAMPLE_RATE as usize / 100;
    let mut out = Vec::new();
    let mut run: Option<(usize, f32)> = None;
    for (i, b) in pcm
        .chunks(block)
        .chain(std::iter::once(&[0.0f32][..]))
        .enumerate()
    {
        let peak = b.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        match (peak > 0.01, run) {
            (true, None) => run = Some((i, peak)),
            (true, Some((s, p))) => run = Some((s, p.max(peak))),
            (false, Some((s, p))) => {
                out.push((
                    s as f32 / 100.0,
                    i as f32 / 100.0,
                    (p * 10.0).round() as usize,
                ));
                run = None;
            }
            _ => {}
        }
    }
    out
}

struct FakeAsr {
    calls: usize,
    unloaded: usize,
    fail: bool,
}

impl TimedTranscriber for FakeAsr {
    fn transcribe_timed(&mut self, pcm: &[f32], _: Lang) -> Result<Vec<TimedWord>, VoiceError> {
        self.calls += 1;
        if self.fail {
            return Err(VoiceError::Stt("fake".into()));
        }
        Ok(bursts(pcm)
            .into_iter()
            .map(|(a, b, level)| w(NAMES[level.min(5)], a, b))
            .collect())
    }

    fn unload_if_idle(&mut self, _: std::time::Duration) {
        self.unloaded += 1;
    }
}

struct FakeDiar {
    fail: bool,
}

impl Diarize for FakeDiar {
    fn diarize(&mut self, pcm: &[f32]) -> Result<Vec<Turn>, VoiceError> {
        if self.fail {
            return Err(VoiceError::Stt("pas disponible".into()));
        }
        Ok(bursts(pcm)
            .into_iter()
            .map(|(a, b, level)| t(level as u32, a, b))
            .collect())
    }
}

fn asr() -> FakeAsr {
    FakeAsr {
        calls: 0,
        unloaded: 0,
        fail: false,
    }
}

/// `spans`: (start s, end s, amplitude) bursts on a channel `seconds` long.
fn channel(seconds: f32, spans: &[(f32, f32, f32)]) -> Vec<f32> {
    let rate = SAMPLE_RATE as f32;
    let mut pcm = vec![0.0f32; (seconds * rate) as usize];
    for &(a, b, amp) in spans {
        for (i, s) in pcm[(a * rate) as usize..(b * rate) as usize]
            .iter_mut()
            .enumerate()
        {
            // A tone, not a constant: the echo filter needs real levels.
            *s = amp * (i as f32 * 0.3).sin().signum();
        }
    }
    pcm
}

fn write(path: &Path, pcm: &[f32]) {
    let mut wav = WavWriter::create(path).unwrap();
    wav.write(pcm).unwrap();
    wav.finish().unwrap();
}

fn recording(dir: &Path, mic: &[f32], system: Option<&[f32]>, ifa: &[(f64, f64)]) -> Recording {
    let mic_path = dir.join("mic.wav");
    write(&mic_path, mic);
    let system_path = system.map(|pcm| {
        let p = dir.join("system.wav");
        write(&p, pcm);
        p
    });
    Recording {
        dir: dir.to_path_buf(),
        mic: mic_path,
        seconds: mic.len() as f64 / SAMPLE_RATE as f64,
        system_state: if system.is_some() {
            SystemAudio::Capturing
        } else {
            SystemAudio::Refused
        },
        system: system_path,
        ifa_spans: ifa.to_vec(),
    }
}

/// A call: the owner (0.1, then 0.13) at 1–2 s and 12–13 s; two others (0.2, 0.3) and Ifa (0.4) on the
/// computer's sound, then the computer silent from 16.5 s to 95 s.
fn call_recording(dir: &Path) -> Recording {
    let mic = channel(100.0, &[(1.0, 2.0, 0.1), (12.0, 13.0, 0.13)]);
    let system = channel(
        100.0,
        &[
            (4.0, 4.5, 0.2),
            (5.0, 5.5, 0.2),
            (7.0, 7.5, 0.3),
            (9.0, 9.5, 0.4),
            (15.0, 15.5, 0.3),
            (16.0, 16.5, 0.2),
            (95.0, 95.5, 0.3),
        ],
    );
    recording(dir, &mic, Some(&system), &[(8.9, 9.6)])
}

#[test]
fn call_recording_by_speaker_then_audio_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let rec = call_recording(dir.path());
    let mut asr = asr();
    let tr = transcribe_recording(
        &rec,
        &mut asr,
        &mut FakeDiar { fail: false },
        Lang::Fr,
        None,
    )
    .unwrap();
    assert_eq!(who(&tr), ["me", "p1", "p2", IFA, "me", "p2", "p1", "p2"]);
    assert_eq!(tr.lines[1].text, "koffi koffi");
    assert_eq!(tr.lines[0].text, "awa");
    assert_eq!(tr.speakers, ["me", "p1", "p2", IFA]);
    assert!(tr.lines.windows(2).all(|p| p[0].start <= p[1].start));
    assert_eq!(tr.gaps.len(), 1);
    assert!((tr.gaps[0].0 - 16.5).abs() < 0.05 && (tr.gaps[0].1 - 95.0).abs() < 0.05);
    assert!(
        asr.unloaded >= 1,
        "the recogniser is freed before the diarizer loads"
    );

    let mut stored = None;
    finish(&rec, &tr, Retention::DeleteAfterTranscript, |t| {
        stored = Some(t.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(stored.as_ref(), Some(&tr));
    assert!(!rec.mic.exists() && !rec.system.as_ref().unwrap().exists());
}

#[test]
fn audio_kept_when_store_fails_or_retention_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let rec = call_recording(dir.path());
    let tr = Transcript::default();
    let err = finish(&rec, &tr, Retention::DeleteAfterTranscript, |_| {
        Err("database locked".into())
    });
    assert!(matches!(err, Err(MeetingError::Store(_))));
    assert!(rec.mic.exists() && rec.system.as_ref().unwrap().exists());
    finish(&rec, &tr, Retention::Days(7), |_| Ok(())).unwrap();
    finish(&rec, &tr, Retention::Keep, |_| Ok(())).unwrap();
    assert!(rec.mic.exists());
}

#[test]
fn owner_check_never_names_someone_else_me() {
    let dir = tempfile::tempdir().unwrap();
    let rec = call_recording(dir.path());
    // The voiceprint rejects the stretch at 12–13 s (a louder voice): someone else at the
    // owner's microphone.
    let mut check = |pcm: &[f32]| Some(peak(pcm) < 0.12);
    let tr = transcribe_recording(
        &rec,
        &mut asr(),
        &mut FakeDiar { fail: false },
        Lang::Fr,
        Some(&mut check),
    )
    .unwrap();
    let late = tr
        .lines
        .iter()
        .find(|l| l.start >= 11.9 && l.start < 13.0)
        .unwrap();
    assert_ne!(late.speaker, ME);
    assert_eq!(tr.lines[0].speaker, ME);
}

fn peak(pcm: &[f32]) -> f32 {
    pcm.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

#[test]
fn refused_system_audio_diarizes_the_room() {
    let dir = tempfile::tempdir().unwrap();
    let mic = channel(10.0, &[(1.0, 1.5, 0.1), (3.0, 3.5, 0.2), (6.0, 6.5, 0.1)]);
    let rec = recording(dir.path(), &mic, None, &[]);
    let tr = transcribe_recording(
        &rec,
        &mut asr(),
        &mut FakeDiar { fail: false },
        Lang::Fr,
        None,
    )
    .unwrap();
    assert_eq!(who(&tr), ["p1", "p2", "p1"]);
    assert_eq!(tr.gaps, vec![(0.0, 10.0)]);

    // With a voiceprint that accepts only the 0.1 voice, that voice is the owner.
    let mut check = |pcm: &[f32]| Some(peak(pcm) < 0.15);
    let tr = transcribe_recording(
        &rec,
        &mut asr(),
        &mut FakeDiar { fail: false },
        Lang::Fr,
        Some(&mut check),
    )
    .unwrap();
    assert_eq!(who(&tr), [ME, "p1", ME]);

    // A voiceprint that cannot tell (`None`) names nobody.
    let mut unsure = |_: &[f32]| None;
    let tr = transcribe_recording(
        &rec,
        &mut asr(),
        &mut FakeDiar { fail: false },
        Lang::Fr,
        Some(&mut unsure),
    )
    .unwrap();
    assert!(!tr.speakers.iter().any(|s| s == ME));
}

#[test]
fn without_a_diarizer_the_others_are_one_voice() {
    let dir = tempfile::tempdir().unwrap();
    let rec = call_recording(dir.path());
    let tr = transcribe_recording(
        &rec,
        &mut asr(),
        &mut FakeDiar { fail: true },
        Lang::Fr,
        None,
    )
    .unwrap();
    assert_eq!(tr.speakers, ["me", "p1", IFA]);
}

#[test]
fn recogniser_error_fails_and_keeps_audio() {
    let dir = tempfile::tempdir().unwrap();
    let rec = call_recording(dir.path());
    let mut failing = FakeAsr {
        calls: 0,
        unloaded: 0,
        fail: true,
    };
    let err = transcribe_recording(
        &rec,
        &mut failing,
        &mut FakeDiar { fail: false },
        Lang::Fr,
        None,
    );
    assert!(matches!(err, Err(MeetingError::Asr(_))));
    assert!(rec.mic.exists());
}

#[test]
fn silence_of_the_computer_is_not_sent_to_the_recogniser() {
    let dir = tempfile::tempdir().unwrap();
    let mic = channel(100.0, &[(1.0, 2.0, 0.1)]);
    let system = vec![0.0f32; 100 * SAMPLE_RATE as usize];
    let rec = recording(dir.path(), &mic, Some(&system), &[]);
    let mut asr = asr();
    let tr = transcribe_recording(
        &rec,
        &mut asr,
        &mut FakeDiar { fail: false },
        Lang::Fr,
        None,
    )
    .unwrap();
    // 100 s in 20 s chunks: only the microphone's non-silent chunk is transcribed.
    assert_eq!(asr.calls, 1);
    assert_eq!(tr.gaps, vec![(0.0, 100.0)]);
}
