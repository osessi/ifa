//! Dictation service with fakes: no microphone, no key listener, no clipboard, no brain.
use super::*;
use ifa_dictation::text::{AppStyle, Snippet};

#[derive(Default)]
struct Calls {
    begun: usize,
    cancelled: usize,
    bands: Vec<Value>,
    earcons: Vec<Earcon>,
    pastes: Vec<String>,
    copies: Vec<String>,
    polished: usize,
    stats: Vec<(u64, f64)>,
    repaste: Vec<bool>,
}

struct FakeDeps {
    calls: Mutex<Calls>,
    begin: Result<(), DictationRefused>,
    audio: Vec<f32>,
    app: Mutex<Option<String>>,
    outcome: PasteOutcome,
    /// The brain's answer; `None`: late (past the deadline) or failed.
    polish: Option<String>,
}

impl Default for FakeDeps {
    fn default() -> Self {
        Self {
            calls: Mutex::default(),
            begin: Ok(()),
            audio: vec![0.1; SAMPLE_RATE as usize],
            app: Mutex::new(Some("com.apple.TextEdit".into())),
            outcome: PasteOutcome::Pasted { read_ms: 5 },
            polish: None,
        }
    }
}

impl FakeDeps {
    fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
        self.calls.lock().unwrap()
    }
}

impl Deps for FakeDeps {
    fn begin(&self) -> Result<(), DictationRefused> {
        self.calls().begun += 1;
        self.begin.clone()
    }
    fn end(&self) -> Receiver<Result<Vec<f32>, VoiceError>> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        tx.send(Ok(self.audio.clone())).unwrap();
        rx
    }
    fn cancel(&self) {
        self.calls().cancelled += 1;
    }
    fn band(&self, ev: Value) {
        self.calls().bands.push(ev);
    }
    fn earcon(&self, kind: Earcon) {
        self.calls().earcons.push(kind);
    }
    fn front_app(&self) -> Option<String> {
        self.app.lock().unwrap().clone()
    }
    fn paste(&self, text: String) -> PasteOutcome {
        self.calls().pastes.push(text);
        self.outcome.clone()
    }
    fn copy(&self, text: &str) -> Result<(), String> {
        self.calls().copies.push(text.into());
        Ok(())
    }
    fn polish(&self, _: &str, _: &str, _: Option<&str>, deadline: Duration) -> Option<String> {
        assert_eq!(deadline, POLISH_DEADLINE);
        self.calls().polished += 1;
        self.polish.clone()
    }
    fn record_stats(&self, words: u64, seconds: f64) {
        self.calls().stats.push((words, seconds));
    }
    fn set_repaste(&self, on: bool) {
        self.calls().repaste.push(on);
    }
}

struct FakeAsr {
    text: String,
    calls: Arc<Mutex<usize>>,
}

impl Recognizer for FakeAsr {
    fn text(&mut self, _: &[f32], _: &str) -> Result<String, String> {
        *self.calls.lock().unwrap() += 1;
        Ok(self.text.clone())
    }
}

fn asr(text: &str) -> (FakeAsr, Arc<Mutex<usize>>) {
    let calls = Arc::new(Mutex::new(0));
    (
        FakeAsr {
            text: text.into(),
            calls: calls.clone(),
        },
        calls,
    )
}

fn session(deps: &Arc<FakeDeps>, text: &str) -> (Session, Arc<Mutex<usize>>) {
    let (asr, calls) = asr(text);
    let mut s = Session::new(deps.clone(), Box::new(asr));
    s.set_config(DictationConfig::default());
    (s, calls)
}

/// Holds the key past the minimum, then releases it.
fn hold_and_release(s: &mut Session) {
    let t0 = Instant::now();
    s.key(KeyEv::Down, t0);
    s.tick(t0 + Duration::from_millis(200));
    s.key(KeyEv::Up, t0 + Duration::from_millis(1200));
}

fn eventually(cond: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

fn phases(deps: &FakeDeps) -> Vec<String> {
    deps.calls()
        .bands
        .iter()
        .map(|b| match b["type"].as_str() {
            Some("end") => "end".to_string(),
            _ => b["data"]["phase"].as_str().unwrap_or_default().to_string(),
        })
        .collect()
}

#[test]
fn hold_release_pastes_rules_applied() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "euh je pense que, hum, c'est bon");
    hold_and_release(&mut s);
    assert!(eventually(|| !deps.calls().pastes.is_empty()));
    assert!(eventually(|| deps.calls().repaste == [true]));
    let c = deps.calls();
    assert_eq!(c.begun, 1);
    assert_eq!(c.pastes, ["Je pense que c'est bon"]);
    assert_eq!(c.earcons, [Earcon::Listen]);
    // Counts only: 5 words over 1 s of audio.
    assert_eq!(c.stats, [(5, 1.0)]);
    assert_eq!(c.polished, 0);
    drop(c);
    assert_eq!(phases(&deps), ["listening", "transcribing", "end"]);
    // No band event carries the text.
    for b in &deps.calls().bands {
        assert!(!b.to_string().contains("pense"), "{b}");
    }
}

#[test]
fn chord_never_starts_a_dictation() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "texte");
    let t0 = Instant::now();
    s.key(KeyEv::Down, t0);
    s.key(KeyEv::OtherKey, t0 + Duration::from_millis(50));
    s.tick(t0 + Duration::from_millis(400));
    s.key(KeyEv::Up, t0 + Duration::from_millis(500));
    assert_eq!(deps.calls().begun, 0);
    assert!(deps.calls().bands.is_empty());
}

#[test]
fn esc_cancels_nothing_pasted() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, asr_calls) = session(&deps, "texte");
    let t0 = Instant::now();
    s.key(KeyEv::Down, t0);
    s.tick(t0 + Duration::from_millis(200));
    s.key(KeyEv::Esc, t0 + Duration::from_millis(600));
    s.key(KeyEv::Up, t0 + Duration::from_millis(900));
    std::thread::sleep(Duration::from_millis(100));
    let c = deps.calls();
    assert_eq!(c.cancelled, 1);
    assert!(c.pastes.is_empty());
    assert_eq!(c.earcons, [Earcon::Listen, Earcon::Stop]);
    assert_eq!(*asr_calls.lock().unwrap(), 0);
    drop(c);
    assert_eq!(phases(&deps), ["listening", "end"]);
}

#[test]
fn disabled_when_voice_disabled_reason_mic() {
    let deps = Arc::new(FakeDeps {
        begin: Err(DictationRefused::Unavailable("voix arrêtée".into())),
        ..FakeDeps::default()
    });
    let (mut s, asr_calls) = session(&deps, "texte");
    hold_and_release(&mut s);
    std::thread::sleep(Duration::from_millis(100));
    assert!(deps.calls().pastes.is_empty());
    assert_eq!(*asr_calls.lock().unwrap(), 0);
    let bands = deps.calls().bands.clone();
    assert_eq!(bands.len(), 1);
    assert_eq!(
        bands[0]["data"],
        json!({ "phase": "error", "reason": "mic" })
    );
}

#[test]
fn turned_off_in_settings_never_records() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "texte");
    s.set_config(DictationConfig {
        enabled: false,
        ..DictationConfig::default()
    });
    hold_and_release(&mut s);
    assert_eq!(deps.calls().begun, 0);
}

#[test]
fn a_held_key_without_speech_pastes_nothing() {
    let deps = Arc::new(FakeDeps {
        audio: vec![0.0; 1000],
        ..FakeDeps::default()
    });
    let (mut s, asr_calls) = session(&deps, "texte");
    hold_and_release(&mut s);
    assert!(eventually(|| phases(&deps).len() == 3));
    assert_eq!(*asr_calls.lock().unwrap(), 0);
    assert!(deps.calls().pastes.is_empty());
}

fn polished_cfg() -> DictationConfig {
    DictationConfig {
        polish: true,
        rules: TextRules {
            default_style: Style::Polished,
            ..TextRules::default()
        },
        ..DictationConfig::default()
    }
}

#[test]
fn polish_timeout_falls_back() {
    let deps = FakeDeps::default();
    let (mut asr, _) = asr("euh bonjour Awa");
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    let text = finish(
        &deps,
        &mut asr,
        &polished_cfg(),
        &pcm,
        Some("com.apple.mail"),
    );
    assert_eq!(
        text.map(|t| t.pasted.to_string()).as_deref(),
        Some("Bonjour Awa")
    );
    assert_eq!(deps.calls().polished, 1);
    assert_eq!(deps.calls().pastes, ["Bonjour Awa"]);
}

#[test]
fn polish_in_time_is_pasted() {
    let deps = FakeDeps {
        polish: Some("Bonjour Awa,".into()),
        ..FakeDeps::default()
    };
    let (mut asr, _) = asr("euh bonjour Awa");
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    finish(
        &deps,
        &mut asr,
        &polished_cfg(),
        &pcm,
        Some("com.apple.mail"),
    );
    assert_eq!(deps.calls().pastes, ["Bonjour Awa,"]);
}

#[test]
fn as_is_never_calls_brain() {
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    // Default settings: clean-up off, even for the « soigné » style.
    let deps = FakeDeps::default();
    let (mut a, _) = asr("euh bonjour");
    let cfg = DictationConfig {
        polish: false,
        ..polished_cfg()
    };
    finish(&deps, &mut a, &cfg, &pcm, None);
    assert_eq!(deps.calls().polished, 0);
    // Verbatim app: nothing cleaned, nothing sent.
    let deps = FakeDeps::default();
    let (mut a, _) = asr("euh bonjour");
    let mut cfg = polished_cfg();
    cfg.rules.app_styles = vec![AppStyle {
        app: "com.openai.chat".into(),
        style: Style::Verbatim,
    }];
    finish(&deps, &mut a, &cfg, &pcm, Some("com.openai.chat"));
    assert_eq!(deps.calls().polished, 0);
    assert_eq!(deps.calls().pastes, ["euh bonjour"]);
}

#[test]
fn terminal_never_polished_into_multiline_enter() {
    let deps = FakeDeps::default();
    let (mut a, _) = asr("ma signature");
    let mut cfg = polished_cfg();
    cfg.rules.snippets = vec![Snippet {
        cue: "ma signature".into(),
        body: "Bonne journée,\nAwa\n".into(),
    }];
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    finish(&deps, &mut a, &cfg, &pcm, Some("com.googlecode.iterm2"));
    assert_eq!(deps.calls().polished, 0);
    let pasted = deps.calls().pastes.clone();
    assert_eq!(pasted, ["Bonne journée, Awa"]);
    assert!(TERMINAL_APPS.iter().all(|t| is_terminal(Some(t))));
    assert!(is_terminal(Some("windowsterminal.exe")));
    assert!(!is_terminal(Some("com.apple.TextEdit")));
}

#[test]
fn not_pasted_offers_copy() {
    let deps = Arc::new(FakeDeps {
        outcome: PasteOutcome::CopiedOnly(CopyReason::SecureField),
        ..FakeDeps::default()
    });
    let (mut s, _) = session(&deps, "code secret");
    hold_and_release(&mut s);
    assert!(eventually(|| deps.calls().repaste == [true]));
    let last = deps.calls().bands.last().cloned().unwrap();
    assert_eq!(
        last["data"],
        json!({ "phase": "copied", "reason": "secure" })
    );
    assert_eq!(last["ttlMs"], COPY_TTL_MS);
    s.copy_last();
    assert_eq!(deps.calls().copies, ["Code secret"]);
    assert_eq!(phases(&deps).last().map(String::as_str), Some("end"));
}

#[test]
fn repaste_uses_ram_only() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "bonjour");
    hold_and_release(&mut s);
    assert!(eventually(|| deps.calls().repaste == [true]));
    s.repaste_last();
    assert_eq!(deps.calls().pastes, ["Bonjour", "Bonjour"]);
    // Lock or sleep: forgotten, the shortcut released.
    s.forget_last();
    assert_eq!(deps.calls().repaste, [true, false]);
    s.repaste_last();
    s.copy_last();
    assert_eq!(deps.calls().pastes.len(), 2);
    assert!(deps.calls().copies.is_empty());
}

#[test]
fn config_reads_the_setting_and_defaults() {
    let cfg = DictationConfig::from_setting(&json!({
        "key": "right_ctrl",
        "lang": "en",
        "rules": { "words": ["Kpodo"], "defaultStyle": "verbatim" }
    }));
    assert!(cfg.enabled);
    assert_eq!(cfg.key, DictKey::RightCtrl);
    assert_eq!(cfg.lang, "en");
    assert_eq!(cfg.rules.words, ["Kpodo"]);
    assert_eq!(cfg.rules.default_style, Style::Verbatim);
    assert!(
        !cfg.polish,
        "the brain's clean-up is off unless the owner turns it on"
    );
    assert_eq!(
        DictationConfig::from_setting(&Value::Null),
        DictationConfig::default()
    );
    assert_eq!(
        DictationConfig::from_setting(&json!(42)),
        DictationConfig::default()
    );
}

#[test]
fn local_day_is_a_calendar_day() {
    let day = local_day(1_761_300_000_000); // 2025-10-24 around 10:00 UTC
    assert!(
        ["2025-10-23", "2025-10-24", "2025-10-25"].contains(&day.as_str()),
        "{day}"
    );
}

#[test]
fn repaste_into_a_terminal_is_one_line() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "ma signature");
    let mut cfg = DictationConfig::default();
    cfg.rules.snippets = vec![Snippet {
        cue: "ma signature".into(),
        body: "Bonne journée,\nAwa".into(),
    }];
    s.set_config(cfg);
    hold_and_release(&mut s);
    assert!(eventually(|| deps.calls().repaste == [true]));
    assert_eq!(deps.calls().pastes, ["Bonne journée,\nAwa"]);
    // Re-pasted into a terminal: one line, never a line break (Enter).
    *deps.app.lock().unwrap() = Some("com.apple.Terminal".into());
    s.repaste_last();
    assert_eq!(deps.calls().pastes[1], "Bonne journée, Awa");
    // « Copier » gives what was pasted the first time.
    s.copy_last();
    assert_eq!(deps.calls().copies, ["Bonne journée,\nAwa"]);
}

#[test]
fn repaste_takes_the_style_of_the_app_in_front_now() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "euh bonjour");
    let mut cfg = DictationConfig::default();
    cfg.rules.app_styles = vec![AppStyle {
        app: "com.openai.chat".into(),
        style: Style::Verbatim,
    }];
    s.set_config(cfg);
    hold_and_release(&mut s);
    assert!(eventually(|| deps.calls().repaste == [true]));
    *deps.app.lock().unwrap() = Some("com.openai.chat".into());
    s.repaste_last();
    assert_eq!(deps.calls().pastes, ["Bonjour", "euh bonjour"]);
}

#[test]
fn mic_not_allowed_says_where_to_allow_it() {
    let deps = Arc::new(FakeDeps {
        begin: Err(DictationRefused::MicNotAllowed),
        ..FakeDeps::default()
    });
    let (mut s, _) = session(&deps, "texte");
    hold_and_release(&mut s);
    let bands = deps.calls().bands.clone();
    assert_eq!(bands.len(), 1);
    assert_eq!(
        bands[0]["data"],
        json!({ "phase": "error", "reason": "micPermission" })
    );
}
