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
    /// The params of each clean-up request.
    polish_params: Vec<Value>,
    stats: Vec<(u64, f64, Option<String>)>,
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
    /// Frames the live sink gets at `begin`.
    live_frames: Mutex<Vec<Vec<f32>>>,
    /// The live sink while « recording ».
    live_sink: Mutex<Option<Sender<Vec<f32>>>>,
    /// The paste crashes (before anything is pasted).
    paste_panics: Mutex<bool>,
    /// The stats write crashes (after the paste).
    stats_panic: bool,
}

/// A live recogniser that hears one word per frame.
struct Words(Vec<&'static str>);

impl LiveText for Words {
    fn push(&mut self, _: &[f32]) -> String {
        const SAID: [&str; 3] = ["bonjour", "Awa", "Koffi"];
        self.0.push(SAID[self.0.len() % 3]);
        self.0.join(" ")
    }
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
            live_frames: Mutex::default(),
            live_sink: Mutex::default(),
            paste_panics: Mutex::new(false),
            stats_panic: false,
        }
    }
}

impl FakeDeps {
    fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
        self.calls.lock().unwrap()
    }
}

impl Deps for FakeDeps {
    fn begin(&self, live: Option<Sender<Vec<f32>>>) -> Result<(), DictationRefused> {
        self.calls().begun += 1;
        if let (Some(live), Ok(())) = (live, &self.begin) {
            // The recording's frames, then the sink dropped (as the engine does at the end).
            for frame in self.live_frames.lock().unwrap().drain(..) {
                live.send(frame).unwrap();
            }
            *self.live_sink.lock().unwrap() = Some(live);
        }
        self.begin.clone()
    }
    fn live(&self, model: Option<&str>, _: &str) -> Option<Box<dyn LiveText>> {
        (model == Some("streaming")).then(|| Box::new(Words(Vec::new())) as Box<dyn LiveText>)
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
    fn paste(&self, text: &str) -> PasteOutcome {
        if *self.paste_panics.lock().unwrap() {
            panic!("paste bug");
        }
        self.calls().pastes.push(text.into());
        self.outcome.clone()
    }
    fn copy(&self, text: &str) -> Result<(), String> {
        self.calls().copies.push(text.into());
        Ok(())
    }
    fn polish(&self, req: &PolishRequest<'_>, deadline: Duration) -> Option<String> {
        assert_eq!(deadline, POLISH_DEADLINE);
        let mut c = self.calls();
        c.polished += 1;
        c.polish_params.push(req.params());
        self.polish.clone()
    }
    fn record_stats(&self, words: u64, seconds: f64, app: Option<&str>) {
        assert!(!self.stats_panic, "stats bug");
        self.calls()
            .stats
            .push((words, seconds, app.map(str::to_owned)));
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
    fn text(&mut self, _: &[f32], _: &str, _: Option<&str>) -> Result<String, AsrError> {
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

fn bounded(r: impl Recognizer + 'static) -> BoundedAsr {
    BoundedAsr::spawn(Box::new(r), ASR_BASE)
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
    assert_eq!(c.stats, [(5, 1.0, Some("com.apple.TextEdit".into()))]);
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
    let (asr, _) = asr("euh bonjour Awa");
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    let text = finish(
        &deps,
        &bounded(asr),
        &polished_cfg(),
        &pcm,
        Some("com.apple.TextEdit"),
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
    let (asr, _) = asr("euh bonjour Awa");
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    finish(
        &deps,
        &bounded(asr),
        &polished_cfg(),
        &pcm,
        Some("com.apple.TextEdit"),
    );
    assert_eq!(deps.calls().pastes, ["Bonjour Awa,"]);
}

#[test]
fn as_is_never_calls_brain() {
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    // Default settings: clean-up off, even for the « soigné » style.
    let deps = FakeDeps::default();
    let (a, _) = asr("euh bonjour");
    let cfg = DictationConfig {
        polish: false,
        ..polished_cfg()
    };
    finish(&deps, &bounded(a), &cfg, &pcm, None);
    assert_eq!(deps.calls().polished, 0);
    // Verbatim app: nothing cleaned, nothing sent.
    let deps = FakeDeps::default();
    let (a, _) = asr("euh bonjour");
    let mut cfg = polished_cfg();
    cfg.rules.app_styles = vec![AppStyle {
        app: "com.openai.chat".into(),
        style: Style::Verbatim,
    }];
    *deps.app.lock().unwrap() = Some("com.openai.chat".into());
    finish(&deps, &bounded(a), &cfg, &pcm, Some("com.openai.chat"));
    assert_eq!(deps.calls().polished, 0);
    assert_eq!(deps.calls().pastes, ["euh bonjour"]);
}

#[test]
fn terminal_never_polished_into_multiline_enter() {
    let deps = FakeDeps::default();
    let (a, _) = asr("ma signature");
    let mut cfg = polished_cfg();
    cfg.rules.snippets = vec![Snippet {
        cue: "ma signature".into(),
        body: "Bonne journée,\nAwa\n".into(),
    }];
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    *deps.app.lock().unwrap() = Some("com.googlecode.iterm2".into());
    finish(
        &deps,
        &bounded(a),
        &cfg,
        &pcm,
        Some("com.googlecode.iterm2"),
    );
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

#[test]
fn natural_style_and_modes_go_to_the_brain_when_allowed() {
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    // « Naturel » too (self-corrections), with the mode and the style.
    let deps = FakeDeps {
        polish: Some("Bonjour Awa.".into()),
        ..FakeDeps::default()
    };
    let (a, _) = asr("euh bonjour Awa");
    let cfg = DictationConfig {
        polish: true,
        ..DictationConfig::default()
    };
    finish(&deps, &bounded(a), &cfg, &pcm, Some("com.apple.TextEdit"));
    assert_eq!(deps.calls().pastes, ["Bonjour Awa."]);
    assert_eq!(
        deps.calls().polish_params,
        [
            json!({ "text": "Bonjour Awa", "lang": "fr", "app": "com.apple.TextEdit",
            "style": "natural", "mode": "polish" })
        ]
    );
    // A translation carries its target; a prompt does not.
    let deps = FakeDeps::default();
    let (a, _) = asr("bonjour");
    let cfg = DictationConfig::from_setting(&json!({
        "polish": true, "mode": "translate", "targetLang": "pt-BR",
        "rules": { "defaultStyle": "polished" }
    }));
    finish(&deps, &bounded(a), &cfg, &pcm, None);
    let p = deps.calls().polish_params[0].clone();
    assert_eq!(
        (
            p["mode"].clone(),
            p["targetLang"].clone(),
            p["style"].clone()
        ),
        (json!("translate"), json!("pt-BR"), json!("polished"))
    );
    let deps = FakeDeps::default();
    let (a, _) = asr("bonjour");
    let cfg = DictationConfig::from_setting(
        &json!({ "polish": true, "mode": "prompt", "targetLang": "de" }),
    );
    finish(&deps, &bounded(a), &cfg, &pcm, None);
    let p = deps.calls().polish_params[0].clone();
    assert_eq!(p["mode"], "prompt");
    assert!(p.get("targetLang").is_none());
    // The brain gave it back as is (`None`): the rules' text is pasted.
    assert_eq!(deps.calls().pastes, ["Bonjour"]);
}

#[test]
fn chosen_model_falls_back_to_the_pack_then_whisper() {
    let some = ifa_voice::stt_models()
        .iter()
        .find(|m| m.runtime_available())
        .expect("a model this build runs");
    let id = some.id.as_str();
    let installed = |m: &ifa_voice::SttModel| m.id == id;
    let missing = |_: &ifa_voice::SttModel| false;
    assert_eq!(pick_asr(Some(id), &installed, true), AsrPick::Library(id));
    // Chosen but not downloaded: the pack's Parakeet, else whisper.
    assert_eq!(pick_asr(Some(id), &missing, true), AsrPick::Pack);
    assert_eq!(pick_asr(Some(id), &missing, false), AsrPick::Whisper);
    // Unknown id or none chosen: the same fallbacks.
    assert_eq!(pick_asr(Some("nope"), &installed, false), AsrPick::Whisper);
    assert_eq!(pick_asr(None, &installed, true), AsrPick::Pack);
    // The chosen model reaches the recogniser.
    let cfg = DictationConfig {
        model: Some(id.into()),
        ..DictationConfig::default()
    };
    struct Seen(Arc<Mutex<Option<String>>>);
    impl Recognizer for Seen {
        fn text(&mut self, _: &[f32], _: &str, model: Option<&str>) -> Result<String, AsrError> {
            *self.0.lock().unwrap() = model.map(str::to_owned);
            Ok("bonjour".into())
        }
    }
    let seen = Arc::new(Mutex::new(None));
    finish(
        &FakeDeps::default(),
        &bounded(Seen(seen.clone())),
        &cfg,
        &[0.1; SAMPLE_RATE as usize],
        None,
    );
    assert_eq!(seen.lock().unwrap().as_deref(), Some(id));
    // `dictation.config` never sets the model (its own setting).
    assert_eq!(
        DictationConfig::from_setting(&json!({ "model": "x" })).model,
        None
    );
}

#[test]
fn stats_summary_is_numbers_only() {
    let mut stats = Stats::default();
    stats.record(90, 60.0, "2026-10-23");
    stats.record_app(90, "2026-10-23", "com.apple.mail");
    stats.record(45, 30.0, "2026-10-24");
    stats.record_app(45, "2026-10-24", "com.tinyspeck.slackmacgap");
    let s = summary(&stats, "2026-10-24");
    assert_eq!(
        (
            s.words,
            s.dictations,
            s.words_per_minute,
            s.streak,
            s.today_words
        ),
        (135, 2, 90, 2, 45)
    );
    assert!((s.minutes_saved - 1.5).abs() < 1e-9);
    assert_eq!(s.top_apps[0], ("com.apple.mail".to_string(), 90));
    let json = serde_json::to_value(&s).unwrap();
    assert_eq!(json["wordsPerMinute"], 90);
}

#[test]
fn live_text_only_from_a_streaming_model_on_a_fast_machine() {
    let streaming = ifa_voice::stt_models()
        .iter()
        .find(|m| m.kind == ifa_voice::SttKind::StreamingTransducer)
        .expect("a streaming model in the catalog");
    let offline = ifa_voice::stt_model("parakeet_tdt_v3").unwrap();
    assert!(live_allowed(streaming, true, 4));
    assert!(live_allowed(streaming, false, 8));
    assert!(
        !live_allowed(streaming, false, 4),
        "small Intel Mac: text at the end only"
    );
    assert!(!live_allowed(offline, true, 16));
}

#[test]
fn live_text_reaches_the_band_while_recording_only() {
    let deps = Arc::new(FakeDeps::default());
    *deps.live_frames.lock().unwrap() = vec![vec![0.1; 512]];
    let (mut s, _) = session(&deps, "bonjour Awa");
    s.set_config(DictationConfig {
        model: Some("streaming".into()),
        ..DictationConfig::default()
    });
    let t0 = Instant::now();
    s.key(KeyEv::Down, t0);
    s.tick(t0 + Duration::from_millis(400));
    assert!(eventually(|| deps
        .calls()
        .bands
        .iter()
        .any(|b| b["data"]["preview"] == "bonjour")));
    // Key up: the sink is closed for the band, later frames show nothing.
    s.key(KeyEv::Up, t0 + Duration::from_millis(900));
    let sink = deps.live_sink.lock().unwrap().take().unwrap();
    std::thread::sleep(LIVE_EVERY);
    let _ = sink.send(vec![0.1; 512]);
    drop(sink);
    assert!(eventually(|| deps.calls().pastes.len() == 1));
    std::thread::sleep(Duration::from_millis(50));
    let previews: Vec<Value> = deps
        .calls()
        .bands
        .iter()
        .filter_map(|b| b["data"].get("preview").cloned())
        .collect();
    assert_eq!(previews, [json!("bonjour")]);
    // Without a streaming model: no sink at all.
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "bonjour");
    hold_and_release(&mut s);
    assert!(eventually(|| deps.calls().pastes.len() == 1));
    assert!(deps.live_sink.lock().unwrap().is_none());
    // The band gets the end of a long text only.
    let long = "mot ".repeat(100);
    assert_eq!(
        live_event(&long)["data"]["preview"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        LIVE_CHARS
    );
}

#[test]
fn app_switched_during_transcription_is_never_multiline_in_a_terminal() {
    let mut cfg = DictationConfig::default();
    cfg.rules.snippets = vec![Snippet {
        cue: "ma signature".into(),
        body: "Bonne journée,\nAwa".into(),
    }];
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    // Released in Notes, Terminal in front once transcribed.
    let deps = FakeDeps::default();
    *deps.app.lock().unwrap() = Some("com.apple.Terminal".into());
    let (a, _) = asr("ma signature");
    let last = finish(&deps, &bounded(a), &cfg, &pcm, Some("com.apple.Notes")).unwrap();
    assert_eq!(deps.calls().pastes, ["Bonne journée, Awa"]);
    assert_eq!(*last.pasted, "Bonne journée, Awa");
    assert_eq!(
        deps.calls().stats[0].2.as_deref(),
        Some("com.apple.Terminal")
    );
    // Same app: shaped once, as released.
    let deps = FakeDeps::default();
    let (a, _) = asr("ma signature");
    finish(&deps, &bounded(a), &cfg, &pcm, Some("com.apple.TextEdit"));
    assert_eq!(deps.calls().pastes, ["Bonne journée,\nAwa"]);
}

#[test]
fn dictation_without_release_ends_at_the_cap() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "bonjour");
    let t0 = Instant::now();
    s.key(KeyEv::Down, t0);
    s.tick(t0 + Duration::from_millis(200));
    assert_eq!(deps.calls().begun, 1);
    assert!(s
        .deadline()
        .is_some_and(|d| d <= Instant::now() + DICTATION_MAX));
    s.tick(Instant::now() + DICTATION_MAX / 2);
    assert!(deps.calls().pastes.is_empty());
    let cap = Instant::now() + DICTATION_MAX;
    s.tick(cap);
    // Ended as if released: transcribed and pasted, the key machine ready again.
    assert!(eventually(|| deps.calls().pastes == ["Bonjour"]));
    s.key(KeyEv::Up, cap + Duration::from_millis(10));
    assert_eq!(deps.calls().pastes.len(), 1);
}

#[test]
fn key_change_while_recording_cancels() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "bonjour");
    let t0 = Instant::now();
    s.key(KeyEv::Down, t0);
    s.tick(t0 + Duration::from_millis(200));
    let other = if DictKey::default_for_os() == DictKey::RightCtrl {
        DictKey::RightOption
    } else {
        DictKey::RightCtrl
    };
    s.set_config(DictationConfig {
        key: other,
        ..DictationConfig::default()
    });
    assert_eq!(
        deps.calls().cancelled,
        1,
        "the old key's release never comes"
    );
    // The same key again (another setting saved): nothing cancelled.
    s.key(KeyEv::Down, t0 + Duration::from_secs(1));
    s.tick(t0 + Duration::from_millis(1200));
    s.set_config(DictationConfig {
        key: other,
        lang: "en".into(),
        ..DictationConfig::default()
    });
    assert_eq!(deps.calls().cancelled, 1);
}

#[test]
fn last_text_expires() {
    let deps = Arc::new(FakeDeps::default());
    let (mut s, _) = session(&deps, "bonjour");
    hold_and_release(&mut s);
    assert!(eventually(|| deps.calls().repaste == [true]));
    let expiry = s.deadline().expect("the last text's expiry");
    s.tick(expiry);
    assert_eq!(deps.calls().repaste, [true, false]);
    s.repaste_last();
    assert_eq!(deps.calls().pastes.len(), 1, "nothing left to re-paste");
}

/// A recogniser that waits, crashes once, or has no model, by call.
struct Rough {
    wait: Duration,
    panics: usize,
    result: Result<String, AsrError>,
    calls: usize,
}

impl Recognizer for Rough {
    fn text(&mut self, _: &[f32], _: &str, _: Option<&str>) -> Result<String, AsrError> {
        self.calls += 1;
        if self.calls <= self.panics {
            panic!("recogniser bug");
        }
        std::thread::sleep(self.wait);
        self.result.clone()
    }
}

fn rough(wait_ms: u64, panics: usize, result: Result<String, AsrError>) -> Rough {
    Rough {
        wait: Duration::from_millis(wait_ms),
        panics,
        result,
        calls: 0,
    }
}

fn last_band(deps: &FakeDeps) -> Value {
    deps.calls().bands.last().cloned().unwrap()
}

#[test]
fn stalled_transcription_is_dropped_and_said() {
    let deps = FakeDeps::default();
    let a = BoundedAsr::spawn(
        Box::new(rough(2000, 0, Ok("bonjour".into()))),
        Duration::from_millis(50),
    );
    // 0.4 s of audio: a budget of 0.45 s, the recogniser takes 2 s.
    let pcm = vec![0.1; SAMPLE_RATE as usize * 4 / 10];
    let started = Instant::now();
    assert!(finish(&deps, &a, &DictationConfig::default(), &pcm, None).is_none());
    assert!(started.elapsed() < Duration::from_millis(1500));
    assert_eq!(
        last_band(&deps)["data"],
        json!({ "phase": "error", "reason": "asrTimeout" })
    );
    assert!(deps.calls().pastes.is_empty());
}

#[test]
fn crashed_recogniser_is_said_and_the_next_dictation_works() {
    let deps = FakeDeps::default();
    let a = bounded(rough(0, 1, Ok("bonjour".into())));
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    let cfg = DictationConfig::default();
    assert!(finish(&deps, &a, &cfg, &pcm, None).is_none());
    assert_eq!(
        last_band(&deps)["data"],
        json!({ "phase": "error", "reason": "asr" })
    );
    assert!(finish(&deps, &a, &cfg, &pcm, None).is_some());
    assert_eq!(deps.calls().pastes, ["Bonjour"]);
}

#[test]
fn no_model_says_where_to_download_one() {
    let deps = FakeDeps::default();
    let a = bounded(rough(0, 0, Err(AsrError::NoModel)));
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    assert!(finish(&deps, &a, &DictationConfig::default(), &pcm, None).is_none());
    assert_eq!(
        last_band(&deps)["data"],
        json!({ "phase": "error", "reason": "asrModel" })
    );
}

#[test]
fn missing_accessibility_is_said_on_the_band() {
    let deps = FakeDeps {
        outcome: PasteOutcome::CopiedOnly(CopyReason::NoAccessibility),
        ..FakeDeps::default()
    };
    let a = bounded(rough(0, 0, Ok("bonjour".into())));
    let pcm = vec![0.1; SAMPLE_RATE as usize];
    finish(&deps, &a, &DictationConfig::default(), &pcm, None);
    assert_eq!(
        last_band(&deps)["data"],
        json!({ "phase": "copied", "reason": "accessibility" })
    );
}

#[test]
fn transcription_budget_grows_with_the_audio() {
    assert_eq!(asr_budget(ASR_BASE, 0), ASR_BASE);
    assert_eq!(
        asr_budget(ASR_BASE, SAMPLE_RATE as usize * 60),
        ASR_BASE + Duration::from_secs(60)
    );
}

/// Says « mot1 », « mot2 »… by call; the first call stalls.
struct Numbered {
    calls: Arc<Mutex<usize>>,
    stall: Duration,
}

impl Recognizer for Numbered {
    fn text(&mut self, _: &[f32], _: &str, _: Option<&str>) -> Result<String, AsrError> {
        let n = {
            let mut c = self.calls.lock().unwrap();
            *c += 1;
            *c
        };
        if n == 1 {
            std::thread::sleep(self.stall);
        }
        Ok(format!("mot{n}"))
    }
}

#[test]
fn late_result_is_discarded_and_the_next_dictation_gets_its_own_text() {
    let calls = Arc::new(Mutex::new(0));
    let a = BoundedAsr::spawn(
        Box::new(Numbered {
            calls: calls.clone(),
            stall: Duration::from_millis(600),
        }),
        Duration::from_millis(50),
    );
    // 0.05 s of audio: a budget of 0.1 s.
    let pcm = vec![0.1; SAMPLE_RATE as usize / 20];
    assert_eq!(a.text(&pcm, "fr", None).unwrap_err(), AsrError::TimedOut);
    // The first call still runs late: the next one fails at once, never queued.
    let t = Instant::now();
    assert_eq!(a.text(&pcm, "fr", None).unwrap_err(), AsrError::TimedOut);
    assert!(t.elapsed() < Duration::from_millis(50));
    assert!(eventually(|| a
        .text(&pcm, "fr", None)
        .is_ok_and(|w| *w == "mot2")));
    // Only live requests reached the recogniser.
    assert_eq!(*calls.lock().unwrap(), 2);
}

#[test]
fn a_crash_in_the_paste_is_said_and_the_next_dictation_works() {
    let deps = Arc::new(FakeDeps {
        paste_panics: Mutex::new(true),
        ..FakeDeps::default()
    });
    let (mut s, _) = session(&deps, "bonjour");
    hold_and_release(&mut s);
    assert!(eventually(
        || phases(&deps).last().map(String::as_str) == Some("error")
    ));
    assert_eq!(
        deps.calls().bands.last().unwrap()["data"],
        json!({ "phase": "error", "reason": "crashed" })
    );
    *deps.paste_panics.lock().unwrap() = false;
    hold_and_release(&mut s);
    assert!(eventually(|| deps.calls().pastes == ["Bonjour"]));
}

#[test]
fn a_crash_after_the_paste_leaves_the_band_as_it_is() {
    // Pasted: the band ends, never an error.
    let deps = Arc::new(FakeDeps {
        stats_panic: true,
        ..FakeDeps::default()
    });
    let (mut s, _) = session(&deps, "bonjour");
    hold_and_release(&mut s);
    assert!(eventually(
        || phases(&deps).last().map(String::as_str) == Some("end")
    ));
    assert_eq!(deps.calls().pastes, ["Bonjour"]);
    assert!(!phases(&deps).contains(&"error".to_string()));
    // Refused: « Copier » stays offered.
    let deps = Arc::new(FakeDeps {
        stats_panic: true,
        outcome: PasteOutcome::CopiedOnly(CopyReason::UnknownField),
        ..FakeDeps::default()
    });
    let (mut s, _) = session(&deps, "bonjour");
    hold_and_release(&mut s);
    assert!(eventually(
        || phases(&deps).last().map(String::as_str) == Some("copied")
    ));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        deps.calls().bands.last().unwrap()["data"],
        json!({ "phase": "copied", "reason": "unreadable" })
    );
}
