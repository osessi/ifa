//! Meeting service with fakes: no device, no model, no brain.
use super::*;
use ifa_meeting::Line;

#[derive(Default)]
struct Calls {
    bands: Vec<Value>,
    recorded: usize,
    stored: Vec<Value>,
    transcribed: usize,
}

struct FakeRec {
    dir: PathBuf,
    state: SystemAudio,
    levels: (f32, f32),
    fails: bool,
}

impl LiveRecording for FakeRec {
    fn levels(&self) -> (f32, f32) {
        self.levels
    }
    fn system_state(&self) -> SystemAudio {
        self.state
    }
    fn ifa_speaking(&self, _: bool) {}
    fn stop(self: Box<Self>) -> Result<Recording, MeetingError> {
        if self.fails {
            return Err(MeetingError::Io(std::io::Error::other("closing failed")));
        }
        Ok(Recording {
            mic: self.dir.join("mic.wav"),
            system: None,
            dir: self.dir.clone(),
            seconds: 3.0,
            system_state: self.state,
            ifa_spans: vec![],
        })
    }
}

struct Fake {
    calls: Mutex<Calls>,
    front: Mutex<Option<FrontApp>>,
    mic: Mutex<Option<bool>>,
    page: bool,
    state: SystemAudio,
    store_ok: Mutex<bool>,
    /// Ifa's own synthetic input is running.
    synthetic: Mutex<bool>,
    stop_fails: bool,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            calls: Mutex::default(),
            front: Mutex::new(None),
            mic: Mutex::new(Some(false)),
            page: false,
            state: SystemAudio::Capturing,
            store_ok: Mutex::new(true),
            synthetic: Mutex::new(false),
            stop_fails: false,
        }
    }
}

impl Fake {
    fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
        self.calls.lock().unwrap()
    }
    fn kinds(&self) -> Vec<String> {
        self.calls()
            .bands
            .iter()
            .map(|b| {
                format!(
                    "{} {}{}",
                    b["type"].as_str().unwrap_or(""),
                    b["kind"].as_str().unwrap_or(""),
                    b["data"]["notice"]
                        .as_str()
                        .map(|n| format!(" {n}"))
                        .unwrap_or_default()
                )
            })
            .collect()
    }
}

impl Deps for Fake {
    fn band(&self, ev: Value) {
        self.calls().bands.push(ev);
    }
    fn record(&self, dir: &Path) -> Result<Box<dyn LiveRecording>, MeetingError> {
        self.calls().recorded += 1;
        std::fs::create_dir_all(dir)?;
        let mut w = ifa_meeting::WavWriter::create(&dir.join("mic.wav"))?;
        w.write(&vec![0.1; 16_000])?;
        w.finish()?;
        Ok(Box::new(FakeRec {
            dir: dir.to_path_buf(),
            state: self.state,
            levels: (0.2, 0.6),
            fails: self.stop_fails,
        }))
    }
    fn front_app(&self) -> Option<FrontApp> {
        self.front.lock().unwrap().clone()
    }
    fn mic_by_other(&self) -> Option<bool> {
        *self.mic.lock().unwrap()
    }
    fn meeting_page(&self, _: i32) -> bool {
        self.page
    }
    fn transcribe(&self, _: &Recording) -> Result<(Transcript, Voices), MeetingError> {
        self.calls().transcribed += 1;
        Ok((
            Transcript {
                speakers: vec!["me".into(), "p1".into()],
                lines: vec![Line {
                    speaker: "p1".into(),
                    start: 0.0,
                    end: 1.0,
                    text: "Bonjour Awa".into(),
                }],
                gaps: vec![],
            },
            Voices::Ok,
        ))
    }
    fn store(&self, ready: Value) -> Result<(), String> {
        if !*self.store_ok.lock().unwrap() {
            return Err("brain absent".into());
        }
        self.calls().stored.push(ready);
        Ok(())
    }
    fn now_ms(&self) -> u64 {
        1_800_000_000_000
    }
    fn input_quiet(&self, _: Instant) -> bool {
        !*self.synthetic.lock().unwrap()
    }
}

fn zoom() -> FrontApp {
    FrontApp {
        id: "us.zoom.xos".into(),
        name: "zoom.us".into(),
        pid: 42,
    }
}

fn session(fake: &Arc<Fake>) -> (Session, Receiver<String>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = unbounded();
    let s = Session::new(
        fake.clone(),
        dir.path().to_path_buf(),
        tx,
        Arc::new(Mutex::new(Status::default())),
    );
    (s, rx, dir)
}

#[test]
fn proposal_never_starts_recording() {
    let fake = Arc::new(Fake::default());
    *fake.front.lock().unwrap() = Some(zoom());
    let (mut s, _rx, _dir) = session(&fake);
    let t0 = Instant::now();
    s.app_front("us.zoom.xos", t0);
    // Not yet on the microphone: no card.
    s.check(t0 + Duration::from_secs(3));
    assert!(fake.calls().bands.is_empty());
    *fake.mic.lock().unwrap() = Some(true);
    s.check(t0 + Duration::from_secs(10));
    let bands = fake.calls().bands.clone();
    assert_eq!(bands.len(), 1);
    assert_eq!(bands[0]["kind"], "proposal");
    assert_eq!(bands[0]["data"]["appId"], "us.zoom.xos");
    // Whatever follows (more checks, « Plus tard »), nothing records.
    s.check(t0 + Duration::from_secs(20));
    s.band_action("proposal", "later", t0 + Duration::from_secs(12));
    s.app_front("us.zoom.xos", t0 + Duration::from_secs(30));
    s.check(t0 + Duration::from_secs(40));
    assert_eq!(fake.calls().recorded, 0);
    assert!(!s.recording());
    // Once per app and cooldown.
    assert_eq!(fake.calls().bands.len(), 1);
}

#[test]
fn start_requires_click_or_voice_command() {
    // The only ways in are the owner's: a click (« Enregistrer ») or the verified voice.
    let fake = Arc::new(Fake::default());
    *fake.front.lock().unwrap() = Some(zoom());
    *fake.mic.lock().unwrap() = Some(true);
    let (mut s, _rx, dir) = session(&fake);
    let t0 = Instant::now();
    s.app_front("us.zoom.xos", t0);
    s.check(t0 + Duration::from_secs(3));
    s.tick();
    assert_eq!(fake.calls().recorded, 0);
    s.band_action("proposal", "record", t0 + Duration::from_secs(4));
    assert_eq!(fake.calls().recorded, 1);
    assert!(s.recording());
    // The id is pending before the devices open, and while recording.
    let pending = load_pending(dir.path()).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].app.as_deref(), Some("us.zoom.xos"));
    // A second start (the voice, another click) while recording does nothing.
    s.start(Via::Voice, None);
    assert_eq!(fake.calls().recorded, 1);
    // A browser without a meeting page is never proposed for.
    let mut p = Proposer::default();
    p.app_front("com.google.Chrome", t0);
    assert_eq!(
        p.check(
            Some("com.google.Chrome"),
            Some(true),
            || false,
            t0 + Duration::from_secs(3)
        ),
        None
    );
    assert_eq!(
        p.check(
            Some("com.google.Chrome"),
            Some(true),
            || true,
            t0 + Duration::from_secs(9)
        ),
        Some("com.google.Chrome".into())
    );
    // An app that is not a meeting app is not watched; leaving the app ends the watch.
    p.app_front("com.apple.TextEdit", t0);
    assert_eq!(p.next_check(), None);
    let mut p = Proposer::default();
    p.app_front("us.zoom.xos", t0);
    assert_eq!(
        p.check(
            Some("com.apple.Finder"),
            Some(true),
            || true,
            t0 + Duration::from_secs(3)
        ),
        None
    );
    assert_eq!(p.next_check(), None);
}

#[test]
fn band_shows_timer_and_level_with_mic_only_mark() {
    let fake = Arc::new(Fake {
        state: SystemAudio::Refused,
        ..Fake::default()
    });
    let (mut s, _rx, _dir) = session(&fake);
    s.start(Via::Click, None);
    s.tick();
    let bands = fake.calls().bands.clone();
    // The card (its timer runs from its start), again with the mic-only mark, then the level.
    assert_eq!(bands[0]["kind"], "meeting");
    assert_eq!(bands[1]["data"]["micOnly"], true);
    assert_eq!(bands[2]["type"], "level");
    assert!((bands[2]["level"].as_f64().unwrap() - 0.6).abs() < 1e-6);
    assert!(s.deadline(Instant::now()).is_some());
    assert_eq!(s.live_card().unwrap()["micOnly"], true);
}

#[test]
fn audio_deleted_after_transcript_per_retention() {
    let fake = Arc::new(Fake::default());
    let (mut s, rx, dir) = session(&fake);
    s.start(Via::Click, Some("Point avec Koffi".into()));
    s.stop();
    let id = rx.try_recv().unwrap();
    let mic = dir.path().join(&id).join("mic.wav");
    // The brain refuses: audio and pending id kept.
    *fake.store_ok.lock().unwrap() = false;
    process(fake.as_ref(), dir.path(), &id);
    assert!(mic.is_file());
    assert_eq!(load_pending(dir.path()).unwrap()[0].attempts, 1);
    // Stored: audio and folder gone, nothing pending.
    *fake.store_ok.lock().unwrap() = true;
    process(fake.as_ref(), dir.path(), &id);
    assert!(!dir.path().join(&id).exists());
    assert!(load_pending(dir.path()).unwrap().is_empty());
    let stored = fake.calls().stored[0].clone();
    assert_eq!(stored["id"], id.as_str());
    assert_eq!(stored["title"], "Point avec Koffi");
    assert_eq!(stored["seconds"], 3.0);
    assert_eq!(stored["lines"][0]["speaker"], "p1");
    assert_eq!(stored["voices"], "ok");
    assert!(fake.kinds().contains(&"start notice meetingReady".into()));
}

#[test]
fn resume_pending_on_launch() {
    let fake = Arc::new(Fake::default());
    let (mut s, rx, dir) = session(&fake);
    // A crash mid-meeting: audio written, never stopped; an orphan folder; a meeting that failed
    // too often.
    let crashed = Pending {
        id: "a1".into(),
        started_at: 1,
        title: None,
        app: None,
        stopped: None,
        attempts: 0,
    };
    let given_up = Pending {
        id: "b2".into(),
        attempts: MAX_ATTEMPTS,
        ..crashed.clone()
    };
    save_pending(dir.path(), &[crashed, given_up]).unwrap();
    for id in ["a1", "b2", "orphan"] {
        std::fs::create_dir_all(dir.path().join(id)).unwrap();
        let mut w = ifa_meeting::WavWriter::create(&dir.path().join(id).join("mic.wav")).unwrap();
        w.write(&vec![0.1; 32_000]).unwrap();
        // No `finish`: the header still says 0 samples, as after a crash.
        drop(w);
    }
    s.resume(true);
    assert!(!dir.path().join("orphan").exists());
    // Both wait for the owner, who is told once.
    assert!(rx.try_recv().is_err());
    assert!(fake
        .kinds()
        .contains(&"start notice meetingWaiting".to_string()));
    let waiting = waiting(dir.path(), None).unwrap();
    assert_eq!(
        waiting
            .iter()
            .map(|w| (w.id.as_str(), w.failed))
            .collect::<Vec<_>>(),
        [("a1", false), ("b2", true)]
    );
    assert!((waiting[0].seconds - 2.0).abs() < 0.01);
    // « Garder »: processed from its files as they are.
    s.keep("a1");
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec!["a1".to_string()]);
    process(fake.as_ref(), dir.path(), "a1");
    let stored = fake.calls().stored[0].clone();
    assert!((stored["seconds"].as_f64().unwrap() - 2.0).abs() < 0.01);
    assert_eq!(stored["systemState"], "refused");
    let left = load_pending(dir.path()).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, "b2");
    // A given-up meeting is not processed again until the owner keeps it.
    process(fake.as_ref(), dir.path(), "b2");
    assert_eq!(fake.calls().transcribed, 1);
    assert!(dir.path().join("b2").join("mic.wav").is_file());
    // « Supprimer »: its audio and entry go.
    s.discard("b2");
    assert!(load_pending(dir.path()).unwrap().is_empty());
    assert!(!dir.path().join("b2").exists());
}

#[test]
fn only_waiting_meetings_are_kept_or_discarded() {
    let fake = Arc::new(Fake::default());
    let (mut s, rx, dir) = session(&fake);
    s.start(Via::Click, None);
    let live = s.live.as_ref().unwrap().id.clone();
    // A stopped meeting queued for processing: not the owner's to discard here.
    let queued = Pending {
        id: "c3".into(),
        started_at: 1,
        title: None,
        app: None,
        stopped: Some(Stopped {
            seconds: 1.0,
            system_state: "capturing".into(),
            ifa_spans: vec![],
        }),
        attempts: 1,
    };
    edit_pending(dir.path(), |l| l.push(queued)).unwrap();
    std::fs::create_dir_all(dir.path().join("c3")).unwrap();
    for id in [live.as_str(), "c3", "../x", "nope"] {
        s.discard(id);
        s.keep(id);
    }
    assert!(rx.try_recv().is_err());
    assert_eq!(load_pending(dir.path()).unwrap().len(), 2);
    assert!(dir.path().join(&live).is_dir() && dir.path().join("c3").is_dir());
    // The live one is never listed.
    assert!(waiting(dir.path(), Some(&live)).unwrap().is_empty());
}

#[test]
fn corrupt_pending_list_is_never_overwritten_nor_swept() {
    let fake = Arc::new(Fake::default());
    let (mut s, rx, dir) = session(&fake);
    std::fs::write(dir.path().join(PENDING_FILE), b"{not json").unwrap();
    std::fs::create_dir_all(dir.path().join("x")).unwrap();
    s.resume(true);
    assert!(dir.path().join("x").exists());
    assert!(rx.try_recv().is_err());
    s.start(Via::Click, None);
    assert_eq!(fake.calls().recorded, 0);
    assert!(fake.kinds().contains(&"start notice meetingFailed".into()));
    assert_eq!(
        std::fs::read(dir.path().join(PENDING_FILE)).unwrap(),
        b"{not json"
    );
}

#[test]
fn stop_on_sleep_or_lock_finalises() {
    // `system_events` calls `stop_meeting` on sleep and lock: the session's stop closes the
    // recording, notes its end and queues it.
    let fake = Arc::new(Fake::default());
    let (mut s, rx, dir) = session(&fake);
    s.start(Via::Voice, None);
    s.stop();
    assert!(!s.recording());
    let id = rx.try_recv().unwrap();
    let p = &load_pending(dir.path()).unwrap()[0];
    assert_eq!(p.id, id);
    assert_eq!(p.stopped.as_ref().unwrap().system_state, "capturing");
    assert!(fake.kinds().contains(&"end meeting".into()));
    assert_eq!(s.deadline(Instant::now()), None);
    // A stop with nothing recording does nothing.
    s.stop();
    assert!(rx.try_recv().is_err());
}

#[test]
fn spoken_commands_are_orders_not_questions() {
    for t in [
        "enregistre la réunion",
        "Ifa, enregistre la réunion",
        "Enregistre cette réunion.",
        "tu peux enregistrer la visio",
        "enregistrez l'appel",
    ] {
        assert_eq!(spoken_command(t), Some(Spoken::Start), "{t}");
    }
    for t in [
        "arrête l'enregistrement",
        "Stoppe l’enregistrement",
        "termine la réunion",
    ] {
        assert_eq!(spoken_command(t), Some(Spoken::Stop), "{t}");
    }
    for t in [
        "qu'a dit Paul à la réunion ?",
        "enregistre la réunion ?",
        "enregistre une note pour la semaine prochaine sur la réunion de lundi",
        "arrête la musique",
        "",
    ] {
        assert_eq!(spoken_command(t), None, "{t}");
    }
}

#[test]
fn meeting_urls_are_https_on_meeting_hosts() {
    assert!(is_meeting_url("https://meet.google.com/abc-defg-hij"));
    assert!(is_meeting_url("https://us02web.zoom.us/j/123"));
    assert!(!is_meeting_url("http://meet.google.com/abc"));
    assert!(!is_meeting_url("https://meet.google.com.evil.example/abc"));
    assert!(!is_meeting_url("https://notzoom.us/j/1"));
    assert!(!is_meeting_url("pas une adresse"));
}

#[test]
fn calendar_proposal_shows_once_and_never_records() {
    let fake = Arc::new(Fake::default());
    let (mut s, _rx, _dir) = session(&fake);
    let t0 = Instant::now();
    s.propose_calendar(t0);
    s.propose_calendar(t0 + Duration::from_secs(60));
    let bands = fake.calls().bands.clone();
    assert_eq!(bands.len(), 1);
    assert_eq!(bands[0]["kind"], "proposal");
    assert_eq!(fake.calls().recorded, 0);
    // While recording, no proposal at all.
    s.start(Via::Click, None);
    s.propose_calendar(t0 + PROPOSAL_COOLDOWN + Duration::from_secs(1));
    assert!(
        fake.calls()
            .bands
            .iter()
            .filter(|b| b["kind"] == "proposal")
            .count()
            == 1
    );
}

#[test]
fn record_click_needs_a_shown_card_a_delay_and_quiet_input() {
    let fake = Arc::new(Fake::default());
    *fake.front.lock().unwrap() = Some(zoom());
    *fake.mic.lock().unwrap() = Some(true);
    let (mut s, _rx, _dir) = session(&fake);
    let t0 = Instant::now();
    // No card shown: « record » does nothing.
    s.band_action("proposal", "record", t0);
    assert_eq!(fake.calls().recorded, 0);
    s.app_front("us.zoom.xos", t0);
    s.check(t0 + Duration::from_secs(3));
    let shown = t0 + Duration::from_secs(3);
    // Too soon after the card appeared (under the cursor): ignored, the card stays.
    s.band_action("proposal", "record", shown + Duration::from_millis(200));
    assert_eq!(fake.calls().recorded, 0);
    // While Ifa's own synthetic input runs: ignored.
    *fake.synthetic.lock().unwrap() = true;
    s.band_action("proposal", "record", shown + Duration::from_secs(2));
    assert_eq!(fake.calls().recorded, 0);
    *fake.synthetic.lock().unwrap() = false;
    // Past the card's own life: ignored.
    s.band_action("proposal", "record", shown + Duration::from_secs(61));
    assert_eq!(fake.calls().recorded, 0);
    // « Plus tard » ends the card: a later « record » is ignored.
    let mut later = session(&fake);
    later.0.propose_calendar(t0);
    later
        .0
        .band_action("proposal", "later", t0 + Duration::from_secs(1));
    later
        .0
        .band_action("proposal", "record", t0 + Duration::from_secs(2));
    assert_eq!(fake.calls().recorded, 0);
    // Shown, after the delay, input quiet: records.
    let mut ok = session(&fake);
    ok.0.propose_calendar(t0);
    ok.0.band_action(
        "proposal",
        "record",
        t0 + crate::protected::MIN_APPROVE_DELAY,
    );
    assert_eq!(fake.calls().recorded, 1);
}

#[test]
fn kept_meeting_without_audio_tells_the_owner() {
    let fake = Arc::new(Fake::default());
    let (mut s, rx, dir) = session(&fake);
    let crashed = Pending {
        id: "d4".into(),
        started_at: 1,
        title: None,
        app: None,
        stopped: None,
        attempts: 0,
    };
    save_pending(dir.path(), &[crashed]).unwrap();
    s.keep("d4");
    let id = rx.try_recv().unwrap();
    process(fake.as_ref(), dir.path(), &id);
    assert!(load_pending(dir.path()).unwrap().is_empty());
    assert_eq!(fake.calls().transcribed, 0);
    assert!(fake
        .kinds()
        .contains(&"start notice meetingEmpty".to_string()));
}

#[test]
fn failed_stop_then_failed_processing_is_not_interrupted() {
    let fake = Arc::new(Fake {
        stop_fails: true,
        ..Fake::default()
    });
    let (mut s, rx, dir) = session(&fake);
    s.start(Via::Click, None);
    s.stop();
    let id = rx.try_recv().unwrap();
    *fake.store_ok.lock().unwrap() = false;
    process(fake.as_ref(), dir.path(), &id);
    // Stopped from its files: queued again at the next launch, never « interrompue ».
    let p = &load_pending(dir.path()).unwrap()[0];
    assert!((p.stopped.as_ref().unwrap().seconds - 1.0).abs() < 0.01);
    assert!(waiting(dir.path(), None).unwrap().is_empty());
    s.resume(true);
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![id]);
}
