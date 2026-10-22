//! Tap spike (throwaway). Commands: `bench`, `side`, `synth [dir]`, `detect <wav>`.

mod onset;
mod rhythm;
mod synth;
mod tdoa;

use onset::{Energy, Params};
use rhythm::{run_blocks, Detector, Pattern};
use std::time::Instant;
use synth::{Class, Label, Rng, CLASSES, SEG_S};

const SR: f64 = 16_000.0;
const STAGE1: [(f64, f64); 4] = [(100.0, 2.0), (200.0, 2.0), (100.0, 4.0), (200.0, 4.0)];
const RECALL_SEGMENTS: usize = 3;

/// Parameters picked by `bench` (copied here so `detect` uses them).
const CHOSEN: Params = Params {
    hp_hz: 100.0,
    block_ms: 2.0,
    ratio: 20.0,
    rise: 3.0,
    refractory_ms: 90.0,
    max_attack_ms: 16.0,
    max_decay_ms: 100.0,
    body_min: 2.0,
    min_gap_ms: 100.0,
    max_gap_ms: 560.0,
    end_ms: 560.0,
    rate_window_s: 3.0,
    rate_max_per_s: 1.5,
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("bench") => bench(),
        Some("eval") => eval_chosen(),
        Some("side") => side(),
        Some("synth") => synth_files(args.get(2).cloned()),
        Some("debug") => debug(args.get(2).map(String::as_str).unwrap_or("mouse")),
        Some("misses") => misses(args.get(2).map(String::as_str).unwrap_or("noise")),
        Some("detect") => detect(args.get(2).expect("detect <wav>")),
        _ => eprintln!("usage: taps-spike bench | eval | side | synth [dir] | detect <wav>"),
    }
}

struct Fixture {
    class: Class,
    labels: Vec<Label>, // empty for background-only
    hours: f64,
    energies: Vec<Vec<[f32; 2]>>, // one per STAGE1 entry
}

fn build(class: Class, recall: bool) -> Fixture {
    let segs = if recall { RECALL_SEGMENTS } else { (class.false_hours() * 3600.0 / SEG_S) as usize };
    let mut stage: Vec<Energy> = STAGE1.iter().map(|&(hp, b)| Energy::new(SR, hp, b)).collect();
    let mut energies = vec![Vec::new(); STAGE1.len()];
    let mut labels = Vec::new();
    for s in 0..segs {
        let mut rng = Rng::new(((class as u64) << 32) | ((recall as u64) << 16) | s as u64);
        let (audio, ls) = synth::segment(class, &mut rng, recall, SR);
        for (st, e) in stage.iter_mut().zip(energies.iter_mut()) {
            st.feed(&audio, e);
        }
        let off = s as f64 * SEG_S;
        labels.extend(ls.into_iter().map(|mut l| {
            l.start_s += off;
            l.last_s += off;
            l
        }));
    }
    Fixture { class, labels, hours: segs as f64 * SEG_S / 3600.0, energies }
}

#[derive(Default, Clone)]
struct Score {
    hits: [u32; 3],
    total: [u32; 3],
    hits10: [u32; 3],
    total10: [u32; 3],
    confused: u32,
    spurious: u32,
    lat: Vec<f64>,
    falses: u32,
    false_hours: f64,
}

impl Score {
    fn recall(&self, c: usize) -> f64 {
        self.hits[c] as f64 / self.total[c].max(1) as f64
    }
    fn recall10(&self) -> f64 {
        self.hits10.iter().sum::<u32>() as f64 / self.total10.iter().sum::<u32>().max(1) as f64
    }
    fn recall_all(&self) -> f64 {
        self.hits.iter().sum::<u32>() as f64 / self.total.iter().sum::<u32>().max(1) as f64
    }
    fn fph(&self) -> f64 {
        self.falses as f64 / self.false_hours.max(1e-9)
    }
    fn pct(&self, q: f64) -> f64 {
        let mut v = self.lat.clone();
        v.sort_by(f64::total_cmp);
        if v.is_empty() { f64::NAN } else { v[((v.len() - 1) as f64 * q) as usize] }
    }
}

fn score_recall(det: &[Pattern], labels: &[Label], s: &mut Score) {
    let mut used = vec![false; det.len()];
    for l in labels {
        let (lo, hi) = (l.last_s * 1000.0, l.last_s * 1000.0 + 1500.0);
        let c = (l.count - 2) as usize;
        s.total[c] += 1;
        if l.snr_db >= 10.0 {
            s.total10[c] += 1;
        }
        if let Some(i) = (0..det.len()).find(|&i| !used[i] && det[i].at_ms >= lo && det[i].at_ms <= hi) {
            used[i] = true;
            if det[i].count == l.count {
                s.hits[c] += 1;
                if l.snr_db >= 10.0 {
                    s.hits10[c] += 1;
                }
                s.lat.push(det[i].at_ms - l.last_s * 1000.0);
            } else {
                s.confused += 1;
            }
        }
    }
    s.spurious += used.iter().filter(|u| !**u).count() as u32;
}

fn evaluate(fx: &[Fixture], si: usize, p: &Params) -> Vec<Score> {
    CLASSES
        .iter()
        .map(|&c| {
            let mut s = Score::default();
            for f in fx.iter().filter(|f| f.class == c) {
                let det = run_blocks(&f.energies[si], p, None);
                if f.labels.is_empty() {
                    s.falses += det.len() as u32;
                    s.false_hours += f.hours;
                } else {
                    score_recall(&det, &f.labels, &mut s);
                }
            }
            s
        })
        .collect()
}

fn feasible(sc: &[Score]) -> bool {
    sc[1].falses == 0 && sc.iter().all(|s| s.fph() <= 1.0)
}

fn bench() {
    let t0 = Instant::now();
    let mut fx = Vec::new();
    for &c in &CLASSES {
        fx.push(build(c, true));
        fx.push(build(c, false));
        eprintln!("built {} ({:.0} s)", c.name(), t0.elapsed().as_secs_f64());
    }
    let mut best: Option<(f64, f64, Params, usize, Vec<Score>)> = None;
    let mut n_feasible = 0;
    let mut n = 0;
    for (si, &(hp, block)) in STAGE1.iter().enumerate() {
        for max_attack in [8.0, 16.0] {
            for body_min in [1.5, 2.0, 3.0] {
                for max_decay in [100.0, 140.0] {
                    for window in [3.0, 10.0] {
                        for refractory in [60.0, 90.0] {
                        let p = Params { hp_hz: hp, block_ms: block, max_attack_ms: max_attack, body_min, max_decay_ms: max_decay, rate_window_s: window, refractory_ms: refractory, ..CHOSEN };
                        let sc = evaluate(&fx, si, &p);
                        n += 1;
                        let ok = feasible(&sc);
                        n_feasible += ok as u32;
                        if std::env::var_os("GRID_VERBOSE").is_some() {
                            let f: Vec<String> = sc.iter().map(|s| format!("{:.1}", s.fph())).collect();
                            let r: Vec<String> = sc.iter().map(|s| format!("{:.1}", 100.0 * s.recall_all())).collect();
                            eprintln!("grid noise10={:.1} recall=[{}] false/h=[{}] hp={hp} block={block} attack={max_attack} body={body_min} decay={max_decay} window={window} refr={refractory}", 100.0 * sc[0].recall10(), r.join(","), f.join(","));
                        }
                        // feasible first, then noise recall at SNR >= 10 dB, then mean recall over all classes
                        let key = (if ok { 1.0 } else { 0.0 }) * 10.0 + sc[0].recall10();
                        let tie = sc.iter().map(|s| s.recall_all()).sum::<f64>() - sc.iter().map(|s| s.fph()).sum::<f64>() * 0.01;
                        if best.as_ref().is_none_or(|b| key > b.0 || (key == b.0 && tie > b.1)) {
                            best = Some((key, tie, p, si, sc));
                        }
                        }
                    }
                }
            }
        }
    }
    let (_, _, p, si, sc) = best.unwrap();
    println!("grid: {n} parameter sets, {n_feasible} meet the false-trigger limits ({:.0} s)", t0.elapsed().as_secs_f64());
    println!("chosen: {p:?}\n");
    table(&sc);
    let _ = si;
    cpu(&p);
}

fn table(sc: &[Score]) {
    println!("| background | recall 2 | recall 3 | recall 4 | recall SNR>=10 | confusion | spurious | false/h (hours) | latency p50/p95 ms |");
    println!("|---|---|---|---|---|---|---|---|---|");
    for (c, s) in CLASSES.iter().zip(sc) {
        let matched = s.hits.iter().sum::<u32>() + s.confused;
        println!(
            "| {} | {:.1} % | {:.1} % | {:.1} % | {:.1} % | {:.1} % | {} | {:.2} ({:.0}) | {:.0} / {:.0} |",
            c.name(),
            100.0 * s.recall(0),
            100.0 * s.recall(1),
            100.0 * s.recall(2),
            100.0 * s.recall10(),
            100.0 * s.confused as f64 / matched.max(1) as f64,
            s.spurious,
            s.fph(),
            s.false_hours,
            s.pct(0.5),
            s.pct(0.95)
        );
    }
}

/// Evaluates CHOSEN only (no grid).
fn eval_chosen() {
    let fx: Vec<Fixture> = CLASSES.iter().flat_map(|&c| [build(c, true), build(c, false)]).collect();
    let si = STAGE1.iter().position(|&(hp, b)| hp == CHOSEN.hp_hz && b == CHOSEN.block_ms).expect("CHOSEN stage 1 in STAGE1");
    println!("params: {CHOSEN:?}\n");
    table(&evaluate(&fx, si, &CHOSEN));
    cpu(&CHOSEN);
}

fn cpu(p: &Params) {
    let mut rng = Rng::new(42);
    let (audio, _) = synth::segment(Class::Typing, &mut rng, true, SR);
    let mut best = f64::MAX;
    for _ in 0..3 {
        let mut d = Detector::new(SR, *p);
        let t = Instant::now();
        let mut n = 0;
        for f in audio.chunks_exact(512) {
            std::hint::black_box(d.push_frame(f));
            n += 1;
        }
        best = best.min(t.elapsed().as_nanos() as f64 / n as f64);
    }
    println!("\nCPU: {best:.0} ns per 32 ms frame (512 samples at 16 kHz), best of 3 runs = {:.3} % of one core", best / 32e6 * 100.0);
}

fn side() {
    let gcc = tdoa::Gcc::new(2048, 48_000.0);
    let win = 960; // 20 ms at 48 kHz
    println!("| delay (samples) | SNR dB | side accuracy, one knock | side accuracy, pattern of 2 (mean delay) | mean abs error (samples) |");
    println!("|---|---|---|---|---|");
    let mut ns = 0.0;
    let mut runs = 0.0;
    for snr in [20.0, 10.0] {
        for d in [0.0, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0] {
            let mut rng = Rng::new(7 + (d * 10.0) as u64 + snr as u64 * 1000);
            let (mut ok, mut ok2, mut err, trials) = (0u32, 0u32, 0.0, 400u32);
            let mut prev = [0.0; 2]; // last estimate per sign
            for k in 0..trials {
                let dd = if k % 2 == 0 { d } else { -d };
                let (a, b, t0) = synth::stereo_knock(&mut rng, dd, snr, 2400);
                // window starts 2 ms before the onset, ±1 ms detector jitter
                let start = ((t0 - 0.002 + rng.range(-0.001, 0.001)) * 48_000.0) as usize;
                let t = Instant::now();
                let est = gcc.delay(&a[start..start + win], &b[start..start + win], 16) as f64;
                ns += t.elapsed().as_nanos() as f64;
                runs += 1.0;
                err += (est - dd).abs();
                let right = |e: f64| est_ok(e, dd);
                ok += right(est) as u32;
                // trials alternate sign; pair trial k with k-2 (same sign) as a 2-knock pattern
                if k % 4 >= 2 {
                    ok2 += right((est + prev[(k % 2) as usize]) / 2.0) as u32;
                }
                if k % 4 < 2 {
                    prev[(k % 2) as usize] = est;
                }
            }
            let pct = |x: u32, t: u32| if d == 0.0 { "n/a".to_string() } else { format!("{:.1} %", 100.0 * x as f64 / t as f64) };
            println!("| {d} | {snr} | {} | {} | {:.2} |", pct(ok, trials), pct(ok2, trials / 2), err / trials as f64);
        }
    }
    println!("\nGCC-PHAT: {:.0} µs per knock (2048-point FFT pair + inverse)", ns / runs / 1000.0);
}

fn est_ok(est: f64, d: f64) -> bool {
    d != 0.0 && est.signum() == d.signum() && est.abs() >= 0.25
}

fn write_wav(path: &std::path::Path, ch: &[&[f32]], sr: u32) {
    let spec = hound::WavSpec { channels: ch.len() as u16, sample_rate: sr, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(path, spec).expect("wav");
    for i in 0..ch[0].len() {
        for c in ch {
            w.write_sample((c[i].clamp(-1.0, 1.0) * 32767.0) as i16).unwrap();
        }
    }
    w.finalize().unwrap();
}

fn labels_json(labels: &[Label]) -> String {
    let rows: Vec<String> = labels
        .iter()
        .map(|l| format!("{{\"start_ms\":{:.0},\"last_ms\":{:.0},\"count\":{},\"side\":\"{}\"}}", l.start_s * 1000.0, l.last_s * 1000.0, l.count, l.side))
        .collect();
    format!("[{}]\n", rows.join(","))
}

fn synth_files(dir: Option<String>) {
    let dir = dir.map(std::path::PathBuf::from).unwrap_or_else(|| {
        std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("Library/Caches/ifa-build/tap-fixtures/synthetic")
    });
    std::fs::create_dir_all(&dir).unwrap();
    let keep = 120.0;
    for &c in &CLASSES {
        let mut rng = Rng::new(1000 + c as u64);
        let (audio, labels) = synth::segment(c, &mut rng, true, SR);
        let labels: Vec<Label> = labels.into_iter().filter(|l| l.last_s < keep - 2.0).collect();
        write_wav(&dir.join(format!("{}.wav", c.slug())), &[&audio[..(keep * SR) as usize]], SR as u32);
        std::fs::write(dir.join(format!("{}.labels.json", c.slug())), labels_json(&labels)).unwrap();
    }
    // 48 kHz stereo: patterns on the left (right channel late) or on the right.
    let sr = 48_000.0;
    let n = (60.0 * sr) as usize;
    let mut rng = Rng::new(2000);
    let mut l = synth::pink(n, &mut rng);
    let mut r = synth::pink(n, &mut rng);
    let g = synth::db_rms(40.0) as f32;
    l.iter_mut().chain(r.iter_mut()).for_each(|x| *x *= g);
    let mut labels = Vec::new();
    let mut t = 2.0;
    while t < 56.0 {
        let count = rng.int(2, 4);
        let left = rng.chance(0.5);
        let d = rng.range(2.0, 12.0) * if left { 1.0 } else { -1.0 };
        let base = rng.range(0.12, 0.45);
        let imp = synth::knock(&mut rng);
        let gain = synth::db_rms(75.0 + rng.range(-12.0, 12.0));
        let start = t;
        for k in 0..count {
            if k > 0 {
                t += base * rng.range(0.85, 1.15);
            }
            imp.render(&mut l, sr, t, gain);
            imp.render(&mut r, sr, t + d / sr, gain);
        }
        labels.push(Label { start_s: start, last_s: t, count: count as u32, side: if left { "left" } else { "right" }, snr_db: 0.0 });
        t += rng.range(3.5, 6.0);
    }
    write_wav(&dir.join("stereo48k.wav"), &[&l, &r], 48_000);
    std::fs::write(dir.join("stereo48k.labels.json"), labels_json(&labels)).unwrap();
    println!("wrote fixtures to {}", dir.display());
}

fn detect(path: &str) {
    let mut rd = hound::WavReader::open(path).expect("open wav");
    let spec = rd.spec();
    let chn = spec.channels as usize;
    let sr = spec.sample_rate as f64;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => rd.samples::<f32>().map(Result::unwrap).collect(),
        hound::SampleFormat::Int => {
            let scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
            rd.samples::<i32>().map(|s| s.unwrap() as f32 / scale).collect()
        }
    };
    let ch: Vec<Vec<f32>> = (0..chn).map(|c| raw.iter().skip(c).step_by(chn).copied().collect()).collect();
    let mono: Vec<f32> = (0..ch[0].len()).map(|i| ch.iter().map(|c| c[i]).sum::<f32>() / chn as f32).collect();
    let mut e = Vec::new();
    Energy::new(sr, CHOSEN.hp_hz, CHOSEN.block_ms).feed(&mono, &mut e);
    let mut knocks = Vec::new();
    let pats = run_blocks(&e, &CHOSEN, Some(&mut knocks));
    println!("{path}: {chn} channel(s) at {sr} Hz, {} knocks, {} patterns", knocks.len(), pats.len());
    let gcc = tdoa::Gcc::new(2048, sr);
    let win = (0.020 * sr) as usize;
    let max_lag = (sr / 3000.0).ceil() as usize; // ~11 cm of microphone spacing
    for p in &pats {
        let mut side = String::new();
        if chn >= 2 && win * 2 <= 2048 {
            let ds: Vec<f32> = knocks
                .iter()
                .filter(|&&k| k >= p.first_ms && k <= p.last_ms)
                .filter_map(|&k| {
                    let s = (((k - 2.0) / 1000.0 * sr).max(0.0)) as usize;
                    (s + win <= ch[0].len()).then(|| gcc.delay(&ch[0][s..s + win], &ch[1][s..s + win], max_lag))
                })
                .collect();
            let mean = ds.iter().sum::<f32>() / ds.len().max(1) as f32;
            side = format!("  delays {ds:.1?} -> {}", if mean > 0.25 { "left" } else if mean < -0.25 { "right" } else { "unknown" });
        }
        println!("  {:>9.0} ms  x{}{}", p.first_ms, p.count, side);
    }
}

/// Prints the false patterns of one background-only segment with the knock onsets inside them.
fn debug(slug: &str) {
    let c = *CLASSES.iter().find(|c| c.slug() == slug).expect("class slug");
    let mut rng = Rng::new(((c as u64) << 32) | 3);
    let (audio, _) = synth::segment(c, &mut rng, false, SR);
    let mut e = Vec::new();
    Energy::new(SR, CHOSEN.hp_hz, CHOSEN.block_ms).feed(&audio, &mut e);
    let mut knocks = Vec::new();
    let pats = run_blocks(&e, &CHOSEN, Some(&mut knocks));
    println!("{} knock-like onsets, {} false patterns in {SEG_S} s", knocks.len(), pats.len());
    for p in pats.iter().take(10) {
        let ks: Vec<f64> = knocks.iter().copied().filter(|&k| k >= p.first_ms && k <= p.last_ms).collect();
        println!("  x{} at {:.0} ms, knocks {ks:.0?}", p.count, p.first_ms);
    }
}

/// Prints the missed patterns of one recall segment with the knock onsets found around them.
fn misses(slug: &str) {
    let c = *CLASSES.iter().find(|c| c.slug() == slug).expect("class slug");
    let mut rng = Rng::new(((c as u64) << 32) | (1 << 16));
    let (audio, labels) = synth::segment(c, &mut rng, true, SR);
    let mut e = Vec::new();
    Energy::new(SR, CHOSEN.hp_hz, CHOSEN.block_ms).feed(&audio, &mut e);
    let mut knocks = Vec::new();
    let pats = run_blocks(&e, &CHOSEN, Some(&mut knocks));
    let mut on = onset::Onsets::new(CHOSEN);
    let others: Vec<f64> = e.iter().enumerate().filter_map(|(i, &x)| match on.push(x, i as f64 * CHOSEN.block_ms) {
        Some(onset::Event::Other(t)) => {
            println!("other at {t:.0} ms: attack/decay/body {:?}", on.last);
            Some(t)
        }
        _ => None,
    }).collect();
    for l in &labels {
        let (a, b) = (l.start_s * 1000.0, l.last_s * 1000.0);
        if pats.iter().any(|p| p.count == l.count && p.at_ms >= b && p.at_ms <= b + 1500.0) {
            continue;
        }
        let ks: Vec<f64> = knocks.iter().map(|&k| k - a).filter(|&k| k > -3000.0 && k < b - a + 600.0).collect();
        let os: Vec<f64> = others.iter().map(|&k| k - a).filter(|&k| k > -3000.0 && k < b - a + 600.0).collect();
        println!("miss x{} snr {:.0} dB span {:.0} ms: knocks at {ks:.0?} others at {os:.0?}", l.count, l.snr_db, b - a);
    }
}
