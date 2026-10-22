//! Tests de la voix d'Ifa (synthèse de l'OS rendue en tampons).
//!
//! La synthèse vers des tampons n'exige aucune autorisation : les tests macOS ne sont pas
//! ignorés. Aucun test de ce fichier n'ouvre de flux audio ni le micro (le lecteur est testé à
//! part, dans `tests/player.rs`, ignoré).
//!
//! Lanceur maison (`harness = false`) : AVFoundation livre les tampons sur la file principale,
//! donc le fil principal doit faire tourner sa boucle pendant que les tests s'exécutent sur un
//! autre fil, exactement comme dans l'app (boucle d'événements sur le fil principal, moteur
//! vocal sur son propre fil).
//!
//! Arguments (sous-ensemble de libtest, voir [`parse`]) : filtres par sous-chaîne, `--skip`,
//! `--exact`, `--list`, `--ignored` (aucun test ignoré ici : rien n'est lancé),
//! `--include-ignored`. Les options à valeur de libtest (`--test-threads`, `--format`,
//! `--color`, `--logfile`, `-Z`, `--shuffle-seed`) consomment leur valeur ; les tests tournent
//! toujours un par un. Une option inconnue fait échouer le lancement (code 101).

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
    use ifa_voice::tts::Synth;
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

    /// Le fil principal livre les tampons : `render` y est refusé aussitôt au lieu de
    /// bloquer l'interface.
    pub fn render_on_the_main_thread_is_refused() {
        let start = Instant::now();
        let err = ifa_voice::tts::system_synth()
            .render("Bonjour", "")
            .unwrap_err();
        assert!(
            matches!(err, VoiceError::Synth(ref m) if m.contains("fil principal")),
            "{err:?}"
        );
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "{:?}",
            start.elapsed()
        );
    }

    /// Lancé pendant que le fil principal ne sert pas sa boucle : `render` échoue après le
    /// délai d'inactivité au lieu de bloquer indéfiniment.
    pub fn render_times_out_when_the_main_loop_is_stalled() {
        let start = Instant::now();
        let err = ifa_voice::tts::MacSynth::new()
            .with_stall_timeout(Duration::from_secs(1))
            .render("Bonjour", "")
            .unwrap_err();
        assert!(
            matches!(err, VoiceError::Synth(ref m) if m.contains("bloquée")),
            "{err:?}"
        );
        let took = start.elapsed();
        assert!(
            took >= Duration::from_secs(1) && took < Duration::from_secs(3),
            "{took:?}"
        );
    }
}

/// Où s'exécute un test.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Fil de travail, fil principal qui fait tourner sa boucle (cas de l'app).
    Worker,
    /// Directement sur le fil principal.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))] // only the macOS tests need it
    Main,
    /// Fil de travail, fil principal qui ne sert pas sa boucle.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))] // only the macOS tests need it
    StalledMain,
}

type Test = (&'static str, Mode, fn());

fn tests() -> Vec<Test> {
    let mut t: Vec<Test> = vec![
        (
            "harness::parses_libtest_flags",
            Mode::Worker,
            parses_libtest_flags,
        ),
        (
            "harness::rejects_unknown_or_incomplete_flags",
            Mode::Worker,
            rejects_unknown_or_incomplete_flags,
        ),
        (
            "harness::selects_with_filters_and_skips",
            Mode::Worker,
            selects_with_filters_and_skips,
        ),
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
            "macos::render_on_the_main_thread_is_refused",
            Mode::Main,
            macos::render_on_the_main_thread_is_refused,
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

/// Options du lanceur.
#[derive(Debug, Default, PartialEq)]
struct Args {
    filters: Vec<String>,
    skips: Vec<String>,
    exact: bool,
    list: bool,
    ignored: bool,
    /// Options acceptées mais sans effet, signalées au lancement.
    warnings: Vec<String>,
}

impl Args {
    fn selects(&self, name: &str) -> bool {
        let hit = |f: &String| {
            if self.exact {
                name == f
            } else {
                name.contains(f.as_str())
            }
        };
        (self.filters.is_empty() || self.filters.iter().any(hit)) && !self.skips.iter().any(hit)
    }
}

/// Analyse les arguments de `cargo test` (sous-ensemble de libtest). Les options à valeur
/// consomment leur valeur (`--opt valeur` ou `--opt=valeur`) : elle ne devient jamais un filtre.
fn parse(args: &[String]) -> Result<Args, String> {
    const VALUED: &[&str] = &[
        "--test-threads",
        "--skip",
        "--format",
        "--color",
        "--logfile",
        "-Z",
        "--shuffle-seed",
    ];
    const FLAGS: &[&str] = &[
        "--exact",
        "--list",
        "--ignored",
        "--include-ignored",
        "--nocapture",
        "--no-capture",
        "--show-output",
        "--quiet",
        "-q",
        "--test",
        "--report-time",
        "--ensure-time",
        "--shuffle",
        "--force-run-in-process",
    ];
    let mut out = Args::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if !arg.starts_with('-') {
            out.filters.push(arg.clone());
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_owned())),
            _ => (arg.as_str(), None),
        };
        // `-Zvaleur` : forme collée de -Z.
        let (name, inline) = match name.strip_prefix("-Z") {
            Some(v) if !v.is_empty() && !name.starts_with("--") => ("-Z", Some(v.to_owned())),
            _ => (name, inline),
        };
        if VALUED.contains(&name) {
            let value = match inline {
                Some(v) => v,
                None => it
                    .next()
                    .cloned()
                    .ok_or_else(|| format!("option {name} sans valeur"))?,
            };
            match name {
                "--skip" => out.skips.push(value),
                "--format" if !matches!(value.as_str(), "pretty" | "terse") => {
                    return Err(format!(
                        "--format {value} non pris en charge (pretty, terse)"
                    ))
                }
                "--logfile" => out
                    .warnings
                    .push("--logfile ignoré : la sortie reste sur la console".into()),
                _ => {}
            }
        } else if FLAGS.contains(&name) && inline.is_none() {
            match name {
                "--exact" => out.exact = true,
                "--list" => out.list = true,
                "--ignored" => out.ignored = true,
                _ => {}
            }
        } else if name == "--bench" {
            return Err("--bench non pris en charge".into());
        } else {
            return Err(format!("option inconnue : {arg}"));
        }
    }
    Ok(out)
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

fn parses_libtest_flags() {
    let a = parse(&strings(&[
        "--test-threads",
        "1",
        "--color=never",
        "--format",
        "terse",
        "-Z",
        "unstable-options",
        "-Zunstable-options",
        "--report-time",
        "--nocapture",
        "--logfile",
        "out.txt",
        "renders",
        "--skip",
        "worker",
        "--exact",
    ]))
    .unwrap();
    assert_eq!(
        a,
        Args {
            filters: strings(&["renders"]),
            skips: strings(&["worker"]),
            exact: true,
            list: false,
            ignored: false,
            warnings: strings(&["--logfile ignoré : la sortie reste sur la console"]),
        }
    );
    let a = parse(&strings(&["--skip=a", "--list", "--include-ignored"])).unwrap();
    assert_eq!((a.skips, a.list, a.ignored), (strings(&["a"]), true, false));
    assert!(parse(&strings(&["--ignored"])).unwrap().ignored);
}

fn rejects_unknown_or_incomplete_flags() {
    for bad in [
        &["--frobnicate"][..],
        &["--test-threads"],
        &["--format", "json"],
        &["--exact=yes"],
        &["--bench"],
    ] {
        assert!(parse(&strings(bad)).is_err(), "{bad:?}");
    }
}

fn selects_with_filters_and_skips() {
    let a = parse(&strings(&["macos", "--skip", "worker"])).unwrap();
    assert!(a.selects("macos::renders_non_silent_audio"));
    assert!(!a.selects("macos::renders_from_worker_threads_without_deadlock"));
    assert!(!a.selects("harness::parses_libtest_flags"));
    let a = parse(&strings(&["--exact", "macos::lists_french_voices"])).unwrap();
    assert!(a.selects("macos::lists_french_voices"));
    assert!(!a.selects("macos::lists_french_voices_too"));
    assert!(parse(&[]).unwrap().selects("anything"));
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse(&raw) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(101);
        }
    };
    for w in &args.warnings {
        eprintln!("warning: {w}");
    }
    let all = tests();
    let total = all.len();
    let selected: Vec<Test> = all.into_iter().filter(|(n, ..)| args.selects(n)).collect();
    if args.list {
        for (name, ..) in &selected {
            println!("{name}: test");
        }
        return;
    }
    // Aucun test ignoré dans ce fichier.
    let selected = if args.ignored { Vec::new() } else { selected };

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
        total - selected.len(),
        start.elapsed().as_secs_f32()
    );
    if !failed.is_empty() {
        std::process::exit(101);
    }
}
