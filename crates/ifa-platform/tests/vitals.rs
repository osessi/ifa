use ifa_platform::vitals::{
    cpu_share, display_name, mood_of, system_probe, Thermal, Vitals, VitalsMood, VitalsProbe,
    VitalsSampler, BUSY_SUSTAINED_S,
};

fn v(cpu: f32, thermal: Thermal, battery: Option<(u8, bool)>) -> Vitals {
    Vitals {
        cpu,
        thermal,
        battery,
        top: None,
    }
}

/// Hands out the given samples in order.
struct Script(Vec<Vitals>);

impl VitalsProbe for Script {
    fn sample(&mut self) -> Vitals {
        self.0.remove(0)
    }
}

#[test]
fn busy_needs_30s_sustained() {
    let busy = v(0.95, Thermal::Nominal, None);
    assert_eq!(mood_of(&busy, 20), VitalsMood::Calm);
    assert_eq!(mood_of(&busy, BUSY_SUSTAINED_S), VitalsMood::Busy);
    // Through the sampler: three busy 10 s samples in a row, a calm one starts over.
    let mut samples = vec![busy.clone(); 3];
    samples.push(v(0.2, Thermal::Nominal, None));
    samples.extend(vec![busy.clone(); 2]);
    let mut s = VitalsSampler::new(Script(samples));
    let moods: Vec<_> = (0..6).map(|_| s.tick(true, false).unwrap().1).collect();
    use VitalsMood::*;
    assert_eq!(moods, [Calm, Calm, Busy, Calm, Calm, Calm]);
}

#[test]
fn hot_beats_busy() {
    let hot_busy = v(0.99, Thermal::Serious, Some((5, false)));
    assert_eq!(mood_of(&hot_busy, 600), VitalsMood::Hot);
    assert_eq!(
        mood_of(&v(0.1, Thermal::Critical, None), 0),
        VitalsMood::Hot
    );
    // Fair is not hot yet.
    assert_eq!(mood_of(&v(0.1, Thermal::Fair, None), 0), VitalsMood::Calm);
}

#[test]
fn sleepy_only_on_battery() {
    assert_eq!(
        mood_of(&v(0.1, Thermal::Nominal, Some((7, false))), 0),
        VitalsMood::Sleepy
    );
    assert_eq!(
        mood_of(&v(0.1, Thermal::Nominal, Some((7, true))), 0),
        VitalsMood::Calm,
        "plugged in"
    );
    assert_eq!(
        mood_of(&v(0.1, Thermal::Nominal, Some((10, false))), 0),
        VitalsMood::Calm
    );
    assert_eq!(
        mood_of(&v(0.1, Thermal::Unknown, None), 0),
        VitalsMood::Calm
    );
}

#[test]
fn sampler_stops_when_orb_hidden_or_low_power() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    struct Counted(Arc<AtomicUsize>);
    impl VitalsProbe for Counted {
        fn sample(&mut self) -> Vitals {
            self.0.fetch_add(1, Ordering::SeqCst);
            v(0.95, Thermal::Nominal, None)
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut s = VitalsSampler::new(Counted(Arc::clone(&calls)));
    assert!(s.tick(false, false).is_none());
    assert!(s.tick(true, true).is_none());
    assert!(s.tick(false, true).is_none());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "hidden or low power: no sample"
    );
    s.tick(true, false).unwrap();
    s.tick(true, false).unwrap();
    // Hidden in between: the busy streak starts over.
    assert!(s.tick(false, false).is_none());
    assert_eq!(s.tick(true, false).unwrap().1, VitalsMood::Calm);
    assert_eq!(s.tick(true, false).unwrap().1, VitalsMood::Calm);
    assert_eq!(s.tick(true, false).unwrap().1, VitalsMood::Busy);
    assert_eq!(calls.load(Ordering::SeqCst), 5);
}

#[test]
fn cpu_share_from_cumulated_times() {
    assert_eq!(cpu_share((100, 1000), (550, 1500)), 0.9);
    assert_eq!(cpu_share((100, 1000), (100, 1000)), 0.0);
    // A counter going back (wrap, reset) never reads as busy.
    assert_eq!(cpu_share((500, 1000), (400, 900)), 0.0);
}

#[test]
fn helper_processes_read_as_their_app() {
    assert_eq!(
        display_name("Google Chrome Helper (Renderer)").as_deref(),
        Some("Google Chrome")
    );
    assert_eq!(display_name("node").as_deref(), Some("node"));
    assert_eq!(display_name("  ").as_deref(), None);
    assert_eq!(display_name(&"x".repeat(300)).unwrap().chars().count(), 40);
    assert_eq!(display_name("a\u{202e}b").as_deref(), Some("ab"));
}

/// Real read of this machine: no permission is asked.
#[test]
fn system_probe_reads_without_permission() {
    let mut p = system_probe();
    let a = p.sample();
    let b = p.sample();
    assert!((0.0..=1.0).contains(&a.cpu) && (0.0..=1.0).contains(&b.cpu));
    if let Some((pct, _)) = b.battery {
        assert!(pct <= 100);
    }
}
