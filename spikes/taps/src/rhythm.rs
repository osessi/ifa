//! Groups knocks into patterns of 2–4 and suppresses busy backgrounds.

use crate::onset::{Energy, Event, Onsets, Params};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug)]
pub struct Pattern {
    pub count: u32,
    pub at_ms: f64,     // emission time
    pub first_ms: f64,
    pub last_ms: f64,
}

pub struct Rhythm {
    p: Params,
    recent: VecDeque<f64>, // every onset (knock or not) of the last rate window
    group: Vec<f64>,
    bad: bool,
    busy_before: bool,
}

impl Rhythm {
    pub fn new(p: Params) -> Self {
        Rhythm { p, recent: VecDeque::new(), group: Vec::new(), bad: false, busy_before: false }
    }

    fn close(&mut self) -> Option<Pattern> {
        let n = self.group.len() as u32;
        let out = if !self.bad && !self.busy_before && (2..=4).contains(&n) {
            Some(Pattern { count: n, at_ms: 0.0, first_ms: self.group[0], last_ms: *self.group.last().unwrap() })
        } else {
            None
        };
        self.group.clear();
        self.bad = false;
        out
    }

    pub fn on_event(&mut self, ev: Event, now: f64) -> Option<Pattern> {
        let mut out = None;
        let t = match ev {
            Event::Knock(t) | Event::Other(t) => t,
        };
        while self.recent.front().is_some_and(|&x| x < t - self.p.rate_window_s * 1000.0) {
            self.recent.pop_front();
        }
        if let Some(&last) = self.group.last() {
            if t - last > self.p.max_gap_ms {
                out = self.close().map(|mut p| {
                    p.at_ms = now;
                    p
                });
            }
        }
        match ev {
            Event::Knock(t) => {
                if let Some(&last) = self.group.last() {
                    if t - last < self.p.min_gap_ms {
                        self.bad = true;
                    }
                } else {
                    self.busy_before = self.recent.len() as f64 > self.p.rate_max_per_s * self.p.rate_window_s;
                }
                self.group.push(t);
            }
            Event::Other(_) => {
                if !self.group.is_empty() {
                    self.bad = true;
                }
            }
        }
        self.recent.push_back(t);
        out
    }

    /// Called every sub-block; closes the group after `end_ms` of silence (no onset pending).
    pub fn tick(&mut self, now: f64, pending: bool) -> Option<Pattern> {
        match self.group.last() {
            Some(&last) if !pending && now - last >= self.p.end_ms => self.close().map(|mut p| {
                p.at_ms = now;
                p
            }),
            _ => None,
        }
    }
}

/// Stage 2 over precomputed sub-block energies.
pub fn run_blocks(energies: &[[f32; 2]], p: &Params, knocks: Option<&mut Vec<f64>>) -> Vec<Pattern> {
    let mut on = Onsets::new(*p);
    let mut rh = Rhythm::new(*p);
    let mut out = Vec::new();
    let mut knocks = knocks;
    for (i, &e) in energies.iter().enumerate() {
        let t = i as f64 * p.block_ms;
        if let Some(ev) = on.push(e, t) {
            if let (Event::Knock(k), Some(v)) = (ev, knocks.as_deref_mut()) {
                v.push(k);
            }
            out.extend(rh.on_event(ev, t));
        }
        out.extend(rh.tick(t, on.pending()));
    }
    out
}

/// Full streaming detector (used for CPU per frame).
pub struct Detector {
    energy: Energy,
    on: Onsets,
    rh: Rhythm,
    buf: Vec<[f32; 2]>,
    blocks: u64,
    block_ms: f64,
}

impl Detector {
    pub fn new(sr: f64, p: Params) -> Self {
        Detector { energy: Energy::new(sr, p.hp_hz, p.block_ms), on: Onsets::new(p), rh: Rhythm::new(p), buf: Vec::with_capacity(64), blocks: 0, block_ms: p.block_ms }
    }
    pub fn push_frame(&mut self, frame: &[f32]) -> Option<Pattern> {
        self.buf.clear();
        self.energy.feed(frame, &mut self.buf);
        let mut out = None;
        for i in 0..self.buf.len() {
            let t = self.blocks as f64 * self.block_ms;
            self.blocks += 1;
            if let Some(ev) = self.on.push(self.buf[i], t) {
                out = out.or(self.rh.on_event(ev, t));
            }
            out = out.or(self.rh.tick(t, self.on.pending()));
        }
        out
    }
}
