//! A whole meeting through the real models (`#[ignore]`): Parakeet, the diarizer and the owner's
//! voiceprint. `IFA_MODELS_DIR` holds the pinned files under their `scripts/models.json` names,
//! `IFA_MEETING_WAV` a synthetic meeting of several voices (16 kHz mono):
//! `IFA_MODELS_DIR=... IFA_MEETING_WAV=... cargo test -p ifa-meeting --test owner_transcript -- --ignored`.
//! Prints counts only.

use ifa_meeting::{
    finish, read_wav, transcribe_recording, Recording, Retention, SystemAudio, WavWriter, IFA, ME,
    SAMPLE_RATE,
};
use ifa_voice::{
    enroll, init_onnx, verify_segment, Diarizer, Lang, ModelPaths, Parakeet, SpeakerModel,
    ACCEPT_THRESHOLD, MIN_ACCEPT_MS,
};
use std::path::{Path, PathBuf};

fn voice_fixture(name: &str) -> Vec<f32> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../ifa-voice/tests/fixtures")
        .join(name);
    read_wav(&path).unwrap()
}

fn write(path: &Path, pcm: &[f32]) {
    let mut wav = WavWriter::create(path).unwrap();
    wav.write(pcm).unwrap();
    wav.finish().unwrap();
}

#[test]
#[ignore = "needs Parakeet, pyannote, WeSpeaker and ONNX Runtime in IFA_MODELS_DIR, and IFA_MEETING_WAV"]
fn meeting_by_speaker_with_the_real_models() {
    let paths = ModelPaths {
        dir: PathBuf::from(std::env::var_os("IFA_MODELS_DIR").unwrap()),
    };
    let meeting = read_wav(Path::new(&std::env::var_os("IFA_MEETING_WAV").unwrap())).unwrap();
    init_onnx(&paths.onnxruntime_dylib()).unwrap();

    // The owner speaks first on the microphone, then the meeting plays on the computer.
    let rate = SAMPLE_RATE as usize;
    let owner = voice_fixture("owner_vodun_1.wav");
    let lead = owner.len() + 2 * rate;
    let mut mic = vec![0.0f32; rate];
    mic.extend_from_slice(&owner);
    mic.resize(lead + meeting.len(), 0.0);
    let mut system = vec![0.0f32; lead];
    system.extend_from_slice(&meeting);

    let dir = tempfile::tempdir().unwrap();
    let rec = Recording {
        dir: dir.path().to_path_buf(),
        mic: dir.path().join("mic.wav"),
        system: Some(dir.path().join("system.wav")),
        seconds: mic.len() as f64 / rate as f64,
        system_state: SystemAudio::Capturing,
        ifa_spans: Vec::new(),
    };
    write(&rec.mic, &mic);
    write(rec.system.as_ref().unwrap(), &system);
    drop((mic, system));

    let mut model = SpeakerModel::new(&paths).unwrap();
    let print = enroll(&mut model, &voice_fixture("owner_enroll_30s.wav")).unwrap();
    let mut check = |pcm: &[f32]| {
        let ms = (pcm.len() * 1000 / rate) as u64;
        if ms < MIN_ACCEPT_MS {
            return None;
        }
        let emb = model.embed(pcm).ok()?;
        Some(verify_segment(&print, &emb, ms, ACCEPT_THRESHOLD).0)
    };

    let mut asr = Parakeet::new(&paths, 4);
    let mut diar = Diarizer::new(&paths, 4);
    let tr = transcribe_recording(&rec, &mut asr, &mut diar, Lang::Fr, Some(&mut check)).unwrap();

    let others = tr.speakers.iter().filter(|s| s.starts_with('p')).count();
    let words: usize = tr
        .lines
        .iter()
        .map(|l| l.text.split_whitespace().count())
        .sum();
    println!(
        "lines {}, words {words}, speakers {:?}, others {others}, gaps {}",
        tr.lines.len(),
        tr.speakers,
        tr.gaps.len()
    );
    assert_eq!(
        tr.lines[0].speaker, ME,
        "the owner's microphone opens the meeting"
    );
    assert!(others >= 2, "the meeting's voices are told apart");
    assert!(tr.lines.windows(2).all(|p| p[0].start <= p[1].start));
    assert!(!tr.speakers.iter().any(|s| s == IFA));

    finish(&rec, &tr, Retention::DeleteAfterTranscript, |_| Ok(())).unwrap();
    assert!(!rec.mic.exists() && !rec.system.as_ref().unwrap().exists());
}
