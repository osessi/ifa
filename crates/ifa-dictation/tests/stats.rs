use std::collections::HashSet;

use ifa_dictation::stats::{
    minutes_saved, streak, word_count, words_per_minute, Stats, APPS_PER_DAY_MAX,
};

fn set(keys: &[&str]) -> HashSet<String> {
    keys.iter().map(|s| s.to_string()).collect()
}

#[test]
fn words_are_counted_like_people_count_them() {
    assert_eq!(word_count("c'est  bon ? oui"), 3);
    assert_eq!(word_count(" ? ! "), 0);
    assert_eq!(word_count("rendez-vous à 15 h"), 4);
}

#[test]
fn wpm_zero_seconds_is_zero() {
    assert_eq!(words_per_minute(150, 0.0), 0);
    assert_eq!(words_per_minute(10, 0.5), 0);
    assert_eq!(words_per_minute(0, 30.0), 0);
    assert_eq!(words_per_minute(150, 60.0), 150);
    assert_eq!(words_per_minute(50, 20.0), 150);
}

#[test]
fn minutes_saved_never_negative() {
    // 450 words typed at 45 wpm = 10 min, spoken in 1 min.
    assert!((minutes_saved(450, 60.0) - 9.0).abs() < 1e-9);
    assert_eq!(minutes_saved(1, 600.0), 0.0);
    assert_eq!(minutes_saved(0, 0.0), 0.0);
    assert_eq!(minutes_saved(10, f64::NAN), 0.0);
}

#[test]
fn streak_counts_consecutive_days_ending_today_or_yesterday() {
    let today = "2026-10-14";
    assert_eq!(
        streak(&set(&["2026-10-14", "2026-10-13", "2026-10-11"]), today),
        2
    );
    assert_eq!(streak(&set(&["2026-10-13", "2026-10-12"]), today), 2);
    assert_eq!(streak(&set(&["2026-10-12"]), today), 0);
    assert_eq!(streak(&set(&[]), today), 0);
}

#[test]
fn streak_crosses_months_years_and_leap_days() {
    assert_eq!(
        streak(
            &set(&["2024-03-01", "2024-02-29", "2024-02-28"]),
            "2024-03-01"
        ),
        3
    );
    assert_eq!(streak(&set(&["2026-01-01", "2025-12-31"]), "2026-01-01"), 2);
    assert_eq!(streak(&set(&["2026-03-01", "2026-02-28"]), "2026-03-01"), 2);
}

#[test]
fn streak_of_a_malformed_day_is_zero() {
    assert_eq!(streak(&set(&["2026-10-14"]), "14/10/2026"), 0);
    assert_eq!(streak(&set(&["2026-10-14"]), "2026-13-01"), 0);
}

#[test]
fn record_adds_up_per_day_without_any_text() {
    let mut s = Stats::default();
    s.record(12, 6.0, "2026-10-13");
    s.record(30, 9.0, "2026-10-14");
    s.record(18, 6.0, "2026-10-14");
    let t = s.totals(None);
    assert_eq!((t.words, t.dictations), (60, 3));
    assert!((t.seconds - 21.0).abs() < 1e-9);
    assert_eq!(s.totals(Some("2026-10-14")).words, 48);
    assert_eq!(s.streak("2026-10-14"), 2);
    // Nothing but numbers is stored.
    let json = serde_json::to_string(&s).unwrap();
    assert_eq!(
        json,
        r#"{"days":{"2026-10-13":{"words":12,"seconds":6.0,"dictations":1},"2026-10-14":{"words":48,"seconds":15.0,"dictations":2}}}"#
    );
}

#[test]
fn record_ignores_empty_and_bad_input() {
    let mut s = Stats::default();
    s.record(0, 3.0, "2026-10-14");
    s.record(5, f64::NAN, "2026-10-14");
    s.record(5, 2.0, "not a day");
    assert_eq!(s.totals(None).dictations, 1);
    assert_eq!(s.totals(None).seconds, 0.0);
}

#[test]
fn stats_save_and_load_locally() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dictation-stats.json");
    // No file yet: empty stats, not an error.
    assert_eq!(Stats::load(&path).unwrap(), Stats::default());
    let mut s = Stats::default();
    s.record(40, 12.0, "2026-10-14");
    s.save(&path).unwrap();
    assert_eq!(Stats::load(&path).unwrap(), s);
    // No temporary file left next to it.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn corrupt_stats_file_is_an_error_not_a_reset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dictation-stats.json");
    std::fs::write(&path, "{not json").unwrap();
    assert!(Stats::load(&path).is_err());
}

#[test]
fn apps_counted_bounded_and_ranked() {
    let mut s = Stats::default();
    s.record_app(10, "2026-10-13", "com.apple.mail");
    s.record_app(30, "2026-10-14", "com.tinyspeck.slackmacgap");
    s.record_app(15, "2026-10-14", "com.apple.mail");
    s.record_app(5, "2026-10-14", "");
    s.record_app(0, "2026-10-14", "notes.exe");
    s.record_app(5, "bad day", "notes.exe");
    s.record_app(5, "2026-10-14", &"x".repeat(200));
    assert_eq!(
        s.top_apps(5),
        vec![
            ("com.tinyspeck.slackmacgap".to_string(), 30),
            ("com.apple.mail".to_string(), 25)
        ]
    );
    assert_eq!(s.top_apps(1).len(), 1);
    for i in 0..(APPS_PER_DAY_MAX + 10) {
        s.record_app(1, "2026-10-15", &format!("app{i}.exe"));
    }
    assert_eq!(s.days["2026-10-15"].apps.len(), APPS_PER_DAY_MAX);
    // Older files without apps still load.
    let old: Stats = serde_json::from_str(
        r#"{"days":{"2026-10-13":{"words":12,"seconds":6.0,"dictations":1}}}"#,
    )
    .unwrap();
    assert!(old.top_apps(5).is_empty());
}
