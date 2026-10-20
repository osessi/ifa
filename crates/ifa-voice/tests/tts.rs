//! Tests de la voix d'Ifa (synthèse de l'OS rendue en tampons).
//!
//! La synthèse vers des tampons n'exige aucune autorisation : les tests macOS ne sont pas
//! ignorés. Aucun test de ce fichier n'ouvre de flux audio ni le micro (le lecteur est testé à
//! part, dans `tests/player.rs`, ignoré).
//!
//! Lanceur maison (`harness = false`) : AVFoundation livre les tampons sur la file principale,
//! donc le fil principal doit faire tourner sa boucle pendant que les tests s'exécutent sur un
//! autre fil, exactement comme dans l'app (boucle d'événements sur le fil principal, moteur
//! vocal sur son propre fil). Arguments acceptés : filtres par sous-chaîne, `--exact`,
//! `--list`, `--ignored` (aucun test ignoré ici : rien n'est lancé) ; les autres options de
//! `cargo test` sont ignorées.

use ifa_voice::tts::{default_voice, VoiceInfo, VoiceQuality};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

fn voice(id: &str, lang: &str, quality: VoiceQuality) -> VoiceInfo {
    VoiceInfo {
        id: id.into(),
        name: id.into(),
        lang: lang.into(),
        quality,
    }
}

fn default_voice_prefers_best_fr_fr() {
    let voices = vec![
        voice("ca-premium", "fr-CA", VoiceQuality::Premium),
        voice("fr-default", "fr-FR", VoiceQuality::Default),
        voice("fr-enhanced", "fr-FR", VoiceQuality::Enhanced),
        voice("fr-enhanced-2", "fr-FR", VoiceQuality::Enhanced),
        voice("en-premium", "en-US", VoiceQuality::Premium),
    ];
    assert_eq!(default_voice(&voices).unwrap().id, "fr-enhanced");
}

fn default_voice_falls_back_to_any_french() {
    let voices = vec![
        voice("en", "en-US", VoiceQuality::Premium),
        voice("ca", "fr-CA", VoiceQuality::Default),
        voice("be", "fr-BE", VoiceQuality::Enhanced),
    ];
    assert_eq!(default_voice(&voices).unwrap().id, "be");
    assert!(default_voice(&[voice("en", "en-US", VoiceQuality::Premium)]).is_none());
}

fn quality_orders_default_enhanced_premium() {
    assert!(VoiceQuality::Default < VoiceQuality::Enhanced);
    assert!(VoiceQuality::Enhanced < VoiceQuality::Premium);
}

#[cfg(not(target_os = "macos"))]
fn unsupported_platform_reports_synth_error() {
    use ifa_voice::VoiceError;
    let mut synth = ifa_voice::tts::system_synth();
    assert!(synth.voices().is_empty());
    assert!(matches!(
        synth.render("Bonjour", ""),
        Err(VoiceError::Synth(ref m)) if m.contains("non disponible")
    ));
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use ifa_voice::{VoiceError, SAMPLE_RATE};

    fn rms_dbfs(pcm: &[f32]) -> f32 {
        let rms = (pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len().max(1) as f32).sqrt();
        20.0 * rms.max(1e-10).log10()
    }

    pub fn lists_french_voices() {
        let voices = ifa_voice::tts::system_synth().voices();
        let french = voices.iter().filter(|v| v.lang.starts_with("fr-")).count();
        assert!(french >= 1, "aucune voix fr-* parmi {}", voices.len());
        assert!(voices
            .iter()
            .all(|v| !v.id.is_empty() && !v.lang.is_empty()));
        assert!(default_voice(&voices).is_some());
    }

    pub fn renders_non_silent_audio() {
        let mut synth = ifa_voice::tts::system_synth();
        let pcm = synth.render("Bonjour", "").unwrap();
        let seconds = pcm.len() as f32 / SAMPLE_RATE as f32;
        assert!(seconds > 0.3, "{seconds} s");
        let db = rms_dbfs(&pcm);
        assert!(db > -40.0, "{db} dBFS");
        assert!(pcm.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    }

    pub fn renders_with_an_explicit_voice() {
        let mut synth = ifa_voice::tts::system_synth();
        let voices = synth.voices();
        let fr = default_voice(&voices).unwrap().id.clone();
        let pcm = synth.render("Bonjour, je suis Ifa.", &fr).unwrap();
        assert!(pcm.len() as f32 / SAMPLE_RATE as f32 > 0.5);
    }

    pub fn unknown_voice_is_an_error() {
        let mut synth = ifa_voice::tts::system_synth();
        let err = synth.render("Bonjour", "voix.inexistante").unwrap_err();
        assert!(
            matches!(err, VoiceError::Synth(ref m) if m.contains("voix.inexistante")),
            "{err:?}"
        );
    }

    pub fn empty_text_renders_nothing() {
        let mut synth = ifa_voice::tts::system_synth();
        assert!(synth.render("  ", "").unwrap().is_empty());
    }

    /// Deux fils rendent chacun deux phrases en même temps, sans interblocage.
    pub fn renders_from_worker_threads_without_deadlock() {
        let start = Instant::now();
        let workers: Vec<_> = (0..2)
            .map(|i| {
                std::thread::spawn(move || {
                    let mut synth = ifa_voice::tts::system_synth();
                    (0..2)
                        .map(|j| synth.render(&format!("Phrase {i} {j}."), "").unwrap().len())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for w in workers {
            assert!(w.join().unwrap().iter().all(|&n| n > 0));
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{:?}",
            start.elapsed()
        );
    }

    /// Lancé sur le fil principal : `render` fait tourner la boucle principale lui-même.
    pub fn renders_on_the_main_thread() {
        let pcm = ifa_voice::tts::system_synth()
            .render("Bonjour", "")
            .unwrap();
        assert!(pcm.len() as f32 / SAMPLE_RATE as f32 > 0.3);
    }

    /// Lancé pendant que le fil principal ne sert pas sa boucle : `render` échoue après le
    /// délai d'inactivité au lieu de bloquer indéfiniment.
    pub fn render_times_out_when_the_main_loop_is_stalled() {
        let start = Instant::now();
        let err = ifa_voice::tts::system_synth()
            .render("Bonjour", "")
            .unwrap_err();
        assert!(
            matches!(err, VoiceError::Synth(ref m) if m.contains("bloquée")),
            "{err:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "{:?}",
            start.elapsed()
        );
    }
}

/// Où s'exécute un test.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Fil de travail, fil principal qui fait tourner sa boucle (cas de l'app).
    Worker,
    /// Directement sur le fil principal.
    Main,
    /// Fil de travail, fil principal qui ne sert pas sa boucle.
    StalledMain,
}

type Test = (&'static str, Mode, fn());

fn tests() -> Vec<Test> {
    let mut t: Vec<Test> = vec![
        (
            "default_voice_prefers_best_fr_fr",
            Mode::Worker,
            default_voice_prefers_best_fr_fr,
        ),
        (
            "default_voice_falls_back_to_any_french",
            Mode::Worker,
            default_voice_falls_back_to_any_french,
        ),
        (
            "quality_orders_default_enhanced_premium",
            Mode::Worker,
            quality_orders_default_enhanced_premium,
        ),
    ];
    #[cfg(not(target_os = "macos"))]
    t.push((
        "unsupported_platform_reports_synth_error",
        Mode::Worker,
        unsupported_platform_reports_synth_error,
    ));
    #[cfg(target_os = "macos")]
    t.extend([
        (
            "macos::lists_french_voices",
            Mode::Worker,
            macos::lists_french_voices as fn(),
        ),
        (
            "macos::renders_non_silent_audio",
            Mode::Worker,
            macos::renders_non_silent_audio,
        ),
        (
            "macos::renders_with_an_explicit_voice",
            Mode::Worker,
            macos::renders_with_an_explicit_voice,
        ),
        (
            "macos::unknown_voice_is_an_error",
            Mode::Worker,
            macos::unknown_voice_is_an_error,
        ),
        (
            "macos::empty_text_renders_nothing",
            Mode::Worker,
            macos::empty_text_renders_nothing,
        ),
        (
            "macos::renders_from_worker_threads_without_deadlock",
            Mode::Worker,
            macos::renders_from_worker_threads_without_deadlock,
        ),
        (
            "macos::renders_on_the_main_thread",
            Mode::Main,
            macos::renders_on_the_main_thread,
        ),
        // En dernier : les tampons livrés en retard ne gênent aucun autre test.
        (
            "macos::render_times_out_when_the_main_loop_is_stalled",
            Mode::StalledMain,
            macos::render_times_out_when_the_main_loop_is_stalled,
        ),
    ]);
    t
}

/// Fait tourner la boucle principale par petites tranches tant que `done` est faux.
fn serve_main_loop(done: impl Fn() -> bool) {
    while !done() {
        #[cfg(target_os = "macos")]
        {
            // SAFETY : lecture d'une constante CoreFoundation.
            let mode = unsafe { objc2_core_foundation::kCFRunLoopDefaultMode };
            objc2_core_foundation::CFRunLoop::run_in_mode(mode, 0.01, false);
        }
        #[cfg(not(target_os = "macos"))]
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn run(mode: Mode, test: fn()) -> bool {
    match mode {
        Mode::Main => catch_unwind(AssertUnwindSafe(test)).is_ok(),
        Mode::Worker | Mode::StalledMain => {
            let worker = std::thread::spawn(test);
            if mode == Mode::Worker {
                serve_main_loop(|| worker.is_finished());
            }
            worker.join().is_ok()
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let filters: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .collect();
    let selected: Vec<Test> = tests()
        .into_iter()
        .filter(|(name, ..)| {
            filters.is_empty()
                || filters.iter().any(|f| {
                    if flag("--exact") {
                        name == f
                    } else {
                        name.contains(f)
                    }
                })
        })
        .collect();
    if flag("--list") {
        for (name, ..) in &selected {
            println!("{name}: test");
        }
        return;
    }
    // Aucun test ignoré dans ce fichier.
    let selected = if flag("--ignored") {
        Vec::new()
    } else {
        selected
    };

    println!("\nrunning {} tests", selected.len());
    let start = Instant::now();
    let mut failed = Vec::new();
    for (name, mode, test) in &selected {
        let ok = run(*mode, *test);
        println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
        if !ok {
            failed.push(*name);
        }
    }
    if !failed.is_empty() {
        println!("\nfailures:");
        for name in &failed {
            println!("    {name}");
        }
    }
    println!(
        "\ntest result: {}. {} passed; {} failed; 0 ignored; 0 measured; {} filtered out; finished in {:.2}s\n",
        if failed.is_empty() { "ok" } else { "FAILED" },
        selected.len() - failed.len(),
        failed.len(),
        tests().len() - selected.len(),
        start.elapsed().as_secs_f32()
    );
    if !failed.is_empty() {
        std::process::exit(101);
    }
}
