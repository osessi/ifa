//! Sortie audio et synthèse partagées entre les démarrages successifs du moteur vocal.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use ifa_voice::tts::{Player, Synth, VoiceInfo};
use ifa_voice::{Lang, Playback, Playing, Reference, Transcriber, VoiceError};

/// Sortie audio réelle ou factice : [`Playback`] et sa perte de flux.
pub trait Output: Playback {
    /// Flux de sortie perdu (périphérique débranché…) : la sortie est à recréer.
    fn is_failed(&self) -> bool;
}

impl Output for Player {
    fn is_failed(&self) -> bool {
        Player::is_failed(self)
    }
}

/// Crée la sortie audio (ouvre le périphérique par défaut en production).
pub type OutputFactory = Box<dyn Fn() -> Result<Arc<dyn Output>, VoiceError> + Send + Sync>;

/// Sortie fermée après ce délai sans rien à jouer : le périphérique n'est pas tenu ouvert
/// (consommation, indicateur « audio en cours » du système) tant qu'Ifa se tait.
pub const OUTPUT_IDLE_CLOSE: Duration = Duration::from_secs(20);
/// Période de vérification du fil de veille de la sortie.
const IDLE_POLL: Duration = Duration::from_secs(1);

/// Dernier énoncé confié à la sortie, partagé avec le moteur : la file se joue dans l'ordre,
/// donc la file est vide quand il est terminé.
type SharedPlay = Arc<Mutex<Box<dyn Playing>>>;

struct Current {
    output: Option<Arc<dyn Output>>,
    gain: f32,
    last_play: Option<SharedPlay>,
    /// Instant où la sortie a été vue sans rien à jouer (`None` : occupée ou pas encore vue).
    idle_since: Option<Instant>,
}

struct Shared {
    factory: OutputFactory,
    current: Mutex<Current>,
    /// Incrémenté à chaque ouverture ou fermeture : la référence d'écho se rebranche dessus.
    generation: AtomicU64,
    /// `None` : jamais fermée au repos.
    idle_close: Option<Duration>,
    /// Fil de veille lancé à chaque ouverture (faux en test : `close_if_idle` appelé à la main).
    watch: bool,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sortie en état de marche, recréée si besoin (verrou tenu par l'appelant).
    fn live(self: &Arc<Self>, current: &mut Current) -> Result<Arc<dyn Output>, VoiceError> {
        if let Some(out) = &current.output {
            if !out.is_failed() {
                return Ok(Arc::clone(out));
            }
            log::warn!("sortie audio perdue : recréation");
        }
        current.output = None;
        let out = (self.factory)()?;
        out.set_gain(current.gain);
        current.output = Some(Arc::clone(&out));
        current.idle_since = None;
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        if self.watch && self.idle_close.is_some() {
            self.spawn_watch(generation);
        }
        Ok(out)
    }

    /// Fil de veille de la sortie ouverte à `generation` : la ferme au repos, puis s'arrête
    /// (aussi dès qu'une autre sortie la remplace ou que la voix est détruite).
    fn spawn_watch(self: &Arc<Self>, generation: u64) {
        let shared = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("ifa-output-idle".into())
            .spawn(move || watch_loop(&shared, generation));
        if let Err(e) = spawned {
            log::warn!("veille de la sortie audio impossible : {e}");
        }
    }

    fn existing(&self) -> Option<Arc<dyn Output>> {
        self.lock().output.clone()
    }

    /// Ferme la sortie si rien n'est à jouer depuis `idle_close`. Vrai si elle a été fermée.
    fn close_if_idle(&self, now: Instant) -> bool {
        let Some(idle) = self.idle_close else {
            return false;
        };
        let mut current = self.lock();
        if current.output.is_none() {
            return false;
        }
        let busy = current
            .last_play
            .as_ref()
            .is_some_and(|p| !p.lock().unwrap_or_else(|e| e.into_inner()).is_finished());
        if busy {
            current.idle_since = None;
            return false;
        }
        let since = *current.idle_since.get_or_insert(now);
        if now.saturating_duration_since(since) < idle {
            return false;
        }
        current.output = None;
        current.last_play = None;
        current.idle_since = None;
        self.generation.fetch_add(1, Ordering::AcqRel);
        log::info!("sortie audio fermée au repos");
        true
    }
}

fn watch_loop(shared: &Weak<Shared>, generation: u64) {
    loop {
        std::thread::sleep(IDLE_POLL);
        let Some(shared) = shared.upgrade() else {
            return;
        };
        if shared.generation.load(Ordering::Acquire) != generation
            || shared.close_if_idle(Instant::now())
        {
            return;
        }
    }
}

/// Sortie recréée si elle a été perdue : le moteur garde un seul `Arc<dyn Playback>` pour toute
/// la vie de l'app. La sortie n'est ouverte qu'au `play` et refermée après
/// [`OUTPUT_IDLE_CLOSE`] sans rien à jouer (rien n'est ouvert tant qu'Ifa ne parle pas).
pub struct ResilientOutput {
    shared: Arc<Shared>,
}

impl ResilientOutput {
    pub fn new(factory: OutputFactory) -> Arc<Self> {
        Self::build(factory, Some(OUTPUT_IDLE_CLOSE), true)
    }

    /// Opens the output now if it is closed (nothing is played), so the next sound starts at once:
    /// the Listen earcon right after « Ifa ». It closes again after [`OUTPUT_IDLE_CLOSE`] unused.
    pub fn warm(&self) {
        let mut current = self.shared.lock();
        if let Err(e) = self.shared.live(&mut current) {
            log::debug!("sortie audio non préparée : {e}");
        }
    }

    fn build(factory: OutputFactory, idle_close: Option<Duration>, watch: bool) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new(Shared {
                factory,
                current: Mutex::new(Current {
                    output: None,
                    gain: 1.0,
                    last_play: None,
                    idle_since: None,
                }),
                generation: AtomicU64::new(0),
                idle_close,
                watch,
            }),
        })
    }
}

/// Énoncé qui n'a pas pu être confié à une sortie.
struct FailedPlay(VoiceError);

impl Playing for FailedPlay {
    fn is_finished(&self) -> bool {
        true
    }
    fn error(&self) -> Option<VoiceError> {
        Some(self.0.clone())
    }
}

/// Énoncé suivi à la fois par le moteur et par la veille de la sortie.
struct TrackedPlay(SharedPlay);

impl Playing for TrackedPlay {
    fn is_finished(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_finished()
    }
    fn error(&self) -> Option<VoiceError> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).error()
    }
}

impl Playback for ResilientOutput {
    fn play(&self, pcm: Vec<f32>) -> Box<dyn Playing> {
        // Verrou tenu jusqu'à la mise en file : la veille ne peut pas fermer la sortie entre
        // son ouverture et l'arrivée de l'énoncé.
        let mut current = self.shared.lock();
        match self.shared.live(&mut current) {
            Ok(out) => {
                let play: SharedPlay = Arc::new(Mutex::new(out.play(pcm)));
                current.last_play = Some(Arc::clone(&play));
                current.idle_since = None;
                Box::new(TrackedPlay(play))
            }
            Err(e) => Box::new(FailedPlay(e)),
        }
    }

    fn stop(&self) {
        if let Some(out) = self.shared.existing() {
            out.stop();
        }
    }

    fn set_gain(&self, gain: f32) {
        let mut current = self.shared.lock();
        current.gain = gain;
        if let Some(out) = &current.output {
            out.set_gain(gain);
        }
    }

    fn reference(&self) -> Box<dyn Reference> {
        Box::new(ResilientReference {
            shared: Arc::clone(&self.shared),
            seen: u64::MAX,
            tap: None,
        })
    }
}

/// Référence d'écho qui suit la sortie courante (silence tant qu'aucune n'est ouverte).
struct ResilientReference {
    shared: Arc<Shared>,
    seen: u64,
    tap: Option<Box<dyn Reference>>,
}

impl Reference for ResilientReference {
    fn pull(&mut self, out: &mut [f32], at: Instant) -> usize {
        let generation = self.shared.generation.load(Ordering::Acquire);
        if generation != self.seen {
            self.seen = generation;
            self.tap = self.shared.existing().map(|o| o.reference());
        }
        match &mut self.tap {
            Some(tap) => tap.pull(out, at),
            None => {
                out.fill(0.0);
                out.len()
            }
        }
    }
}

/// Synthèse dont la voix se change sans redémarrer le moteur : la voix demandée par le moteur
/// est ignorée au profit du réglage courant.
pub struct SharedVoiceSynth {
    inner: Box<dyn Synth>,
    voice: Arc<Mutex<String>>,
}

impl SharedVoiceSynth {
    pub fn new(inner: Box<dyn Synth>, voice: Arc<Mutex<String>>) -> Self {
        Self { inner, voice }
    }
}

impl Synth for SharedVoiceSynth {
    fn voices(&self) -> Vec<VoiceInfo> {
        self.inner.voices()
    }

    fn render(&mut self, text: &str, _voice_id: &str) -> Result<Vec<f32>, VoiceError> {
        let voice = self.voice.lock().unwrap_or_else(|e| e.into_inner()).clone();
        self.inner.render(text, &voice)
    }
}

/// Un seul modèle whisper `small` pour le mot d'éveil et le pousser-pour-parler (tous deux sur
/// le fil du moteur, jamais en même temps) : environ 200 Mo de moins qu'avec deux copies.
#[derive(Clone)]
pub struct SharedTranscriber(pub Arc<Mutex<Box<dyn Transcriber>>>);

impl Transcriber for SharedTranscriber {
    fn transcribe(
        &mut self,
        pcm: &[f32],
        lang: Lang,
        prompt: Option<&str>,
    ) -> Result<String, VoiceError> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transcribe(pcm, lang, prompt)
    }

    fn unload_if_idle(&mut self, idle: Duration) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unload_if_idle(idle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    struct FakeOutput {
        id: usize,
        failed: AtomicBool,
        plays: AtomicUsize,
        gain: Mutex<f32>,
        /// Les énoncés joués se terminent quand ce drapeau passe à vrai.
        done: Arc<AtomicBool>,
    }

    struct FakePlay(Arc<AtomicBool>);
    impl Playing for FakePlay {
        fn is_finished(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        fn error(&self) -> Option<VoiceError> {
            None
        }
    }

    struct IdRef(usize);
    impl Reference for IdRef {
        fn pull(&mut self, out: &mut [f32], _at: Instant) -> usize {
            out.fill(self.0 as f32);
            out.len()
        }
    }

    impl Playback for FakeOutput {
        fn play(&self, _pcm: Vec<f32>) -> Box<dyn Playing> {
            self.plays.fetch_add(1, Ordering::SeqCst);
            Box::new(FakePlay(Arc::clone(&self.done)))
        }
        fn stop(&self) {}
        fn set_gain(&self, gain: f32) {
            *self.gain.lock().unwrap() = gain;
        }
        fn reference(&self) -> Box<dyn Reference> {
            Box::new(IdRef(self.id))
        }
    }

    impl Output for FakeOutput {
        fn is_failed(&self) -> bool {
            self.failed.load(Ordering::SeqCst)
        }
    }

    type Made = Arc<Mutex<Vec<Arc<FakeOutput>>>>;

    fn factory(made: &Made) -> OutputFactory {
        let m = Arc::clone(made);
        Box::new(move || {
            let mut made = m.lock().unwrap();
            let o = Arc::new(FakeOutput {
                id: made.len() + 1,
                failed: AtomicBool::new(false),
                plays: AtomicUsize::new(0),
                gain: Mutex::new(1.0),
                done: Arc::new(AtomicBool::new(true)),
            });
            made.push(Arc::clone(&o));
            Ok(o as Arc<dyn Output>)
        })
    }

    fn resilient() -> (Arc<ResilientOutput>, Made) {
        let made: Made = Arc::default();
        let out = ResilientOutput::build(factory(&made), Some(OUTPUT_IDLE_CLOSE), false);
        (out, made)
    }

    #[test]
    fn the_output_closes_when_idle_and_reopens_on_the_next_play() {
        let (out, made) = resilient();
        let mut reference = out.reference();
        out.set_gain(0.4);
        out.play(vec![0.0; 10]);
        let mut buf = [0.0f32; 2];
        reference.pull(&mut buf, Instant::now());
        assert_eq!(buf, [1.0; 2]);

        let t0 = Instant::now();
        assert!(!out.shared.close_if_idle(t0), "repos tout juste constaté");
        assert!(!out
            .shared
            .close_if_idle(t0 + OUTPUT_IDLE_CLOSE - Duration::from_millis(1)));
        assert!(out.shared.close_if_idle(t0 + OUTPUT_IDLE_CLOSE), "fermée");
        assert!(out.shared.existing().is_none());
        reference.pull(&mut buf, Instant::now());
        assert_eq!(buf, [0.0; 2], "référence muette sortie fermée");
        assert_eq!(made.lock().unwrap().len(), 1);

        out.play(vec![0.0; 10]);
        let made_now = made.lock().unwrap().clone();
        assert_eq!(made_now.len(), 2, "rouverte au play suivant");
        assert_eq!(made_now[1].plays.load(Ordering::SeqCst), 1);
        assert_eq!(*made_now[1].gain.lock().unwrap(), 0.4, "gain conservé");
        reference.pull(&mut buf, Instant::now());
        assert_eq!(buf, [2.0; 2], "référence rebranchée sur la sortie rouverte");
    }

    #[test]
    fn warm_opens_a_closed_output_once_and_it_still_closes_when_idle() {
        let (out, made) = resilient();
        out.warm();
        out.warm();
        assert_eq!(made.lock().unwrap().len(), 1, "opened once");
        assert_eq!(
            made.lock().unwrap()[0].plays.load(Ordering::SeqCst),
            0,
            "nothing played"
        );
        // The earcon that follows uses the open output.
        out.play(vec![0.0; 10]);
        assert_eq!(made.lock().unwrap().len(), 1);
        let t0 = Instant::now();
        assert!(!out.shared.close_if_idle(t0));
        assert!(
            out.shared.close_if_idle(t0 + OUTPUT_IDLE_CLOSE),
            "closes unused"
        );
    }

    #[test]
    fn the_output_stays_open_while_something_is_queued() {
        let (out, made) = resilient();
        out.play(vec![0.0; 10]);
        let first = Arc::clone(&made.lock().unwrap()[0]);
        first.done.store(false, Ordering::SeqCst);
        let playing = out.play(vec![0.0; 10]);
        let t0 = Instant::now();
        assert!(!out.shared.close_if_idle(t0));
        assert!(
            !out.shared.close_if_idle(t0 + OUTPUT_IDLE_CLOSE * 3),
            "occupée"
        );
        assert!(!playing.is_finished());

        // Fin de l'énoncé : le délai court à partir du moment où le repos est constaté.
        first.done.store(true, Ordering::SeqCst);
        let t1 = t0 + OUTPUT_IDLE_CLOSE * 4;
        assert!(!out.shared.close_if_idle(t1));
        assert!(!out.shared.close_if_idle(t1 + OUTPUT_IDLE_CLOSE / 2));
        assert!(out.shared.close_if_idle(t1 + OUTPUT_IDLE_CLOSE));
        assert!(playing.is_finished());
    }

    #[test]
    fn a_new_play_restarts_the_idle_delay() {
        let (out, _made) = resilient();
        out.play(vec![0.0; 10]);
        let t0 = Instant::now();
        assert!(!out.shared.close_if_idle(t0));
        out.play(vec![0.0; 10]);
        assert!(
            !out.shared.close_if_idle(t0 + OUTPUT_IDLE_CLOSE),
            "délai relancé"
        );
        assert!(out.shared.close_if_idle(t0 + OUTPUT_IDLE_CLOSE * 2));
    }

    #[test]
    fn the_idle_watch_closes_a_real_timer_output() {
        let made: Made = Arc::default();
        let out = ResilientOutput::build(factory(&made), Some(Duration::from_millis(1)), true);
        out.play(vec![0.0; 10]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while out.shared.existing().is_some() {
            assert!(
                Instant::now() < deadline,
                "la veille aurait dû fermer la sortie"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(made.lock().unwrap().len(), 1);
    }

    #[test]
    fn nothing_is_opened_before_the_first_play() {
        let (out, made) = resilient();
        out.stop();
        out.set_gain(0.3);
        let mut buf = [1.0f32; 4];
        out.reference().pull(&mut buf, Instant::now());
        assert_eq!(buf, [0.0; 4]);
        assert!(made.lock().unwrap().is_empty());
    }

    #[test]
    fn a_lost_output_is_recreated_and_the_reference_follows_it() {
        let (out, made) = resilient();
        let mut reference = out.reference();
        out.play(vec![0.0; 10]);
        let mut buf = [0.0f32; 2];
        reference.pull(&mut buf, Instant::now());
        assert_eq!(buf, [1.0; 2]);

        out.set_gain(0.3);
        made.lock().unwrap()[0].failed.store(true, Ordering::SeqCst);
        out.play(vec![0.0; 10]);
        let made_now = made.lock().unwrap().clone();
        assert_eq!(made_now.len(), 2, "sortie recréée");
        assert_eq!(made_now[1].plays.load(Ordering::SeqCst), 1);
        assert_eq!(*made_now[1].gain.lock().unwrap(), 0.3, "gain reporté");
        reference.pull(&mut buf, Instant::now());
        assert_eq!(buf, [2.0; 2], "référence rebranchée sur la nouvelle sortie");
    }

    #[test]
    fn a_failing_factory_reports_the_error_on_the_play() {
        let out = ResilientOutput::new(Box::new(|| {
            Err(VoiceError::Audio("aucune sortie audio disponible".into()))
        }));
        let playing = out.play(vec![0.0; 10]);
        assert!(playing.is_finished());
        assert!(playing.error().is_some());
    }

    struct EchoSynth(Arc<Mutex<Vec<String>>>);
    impl Synth for EchoSynth {
        fn voices(&self) -> Vec<VoiceInfo> {
            Vec::new()
        }
        fn render(&mut self, _text: &str, voice: &str) -> Result<Vec<f32>, VoiceError> {
            self.0.lock().unwrap().push(voice.to_string());
            Ok(Vec::new())
        }
    }

    #[test]
    fn synth_uses_the_current_voice_setting() {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let voice = Arc::new(Mutex::new("a".to_string()));
        let mut synth =
            SharedVoiceSynth::new(Box::new(EchoSynth(Arc::clone(&seen))), Arc::clone(&voice));
        synth.render("x", "ignored").unwrap();
        *voice.lock().unwrap() = "b".into();
        synth.render("x", "ignored").unwrap();
        assert_eq!(*seen.lock().unwrap(), ["a", "b"]);
    }
}
