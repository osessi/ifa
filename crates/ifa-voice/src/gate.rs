//! Porte d'énergie : réveille Silero seulement quand le signal dépasse le bruit de fond.

use std::collections::VecDeque;

/// Fenêtre de la moyenne du bruit (trames fermées) : 3 s.
const NOISE_FRAMES: usize = 94;
/// Fenêtre de détection d'un bruit stationnaire (ventilateur…) : 1,5 s.
const STATIONARY_FRAMES: usize = 47;
/// Une fenêtre est stationnaire si son minimum vaut au moins cette part de sa moyenne :
/// la parole a des creux, un bruit continu non.
const STATIONARY_MIN_RATIO: f32 = 0.6;
/// ... et son maximum au plus cette part de sa moyenne (la parole fluctue bien plus).
const STATIONARY_MAX_RATIO: f32 = 1.6;
/// Porte ouverte en continu depuis 3 s : un bruit stationnaire est réappris (hausse du bruit).
const RELEARN_FRAMES: usize = 94;
/// La porte reste ouverte 1 s après la dernière trame au-dessus du seuil.
const HOLD_FRAMES: usize = 32;
/// Multiplicateur du bruit de fond pour obtenir le seuil.
const NOISE_MARGIN: f32 = 3.0;
/// Plancher du seuil : −50 dBFS.
pub(crate) const FLOOR_RMS: f32 = 0.003_162_277_7;
/// Plancher du seuil de voisement de [`EnergyGate::voiced_threshold`] : −60 dBFS.
const VOICED_FLOOR_RMS: f32 = 0.001;

/// Seuil adaptatif sur l'énergie RMS des trames.
///
/// Le seuil vaut le bruit de fond estimé × 3 (plancher −50 dBFS). Le bruit est la moyenne
/// glissante (3 s) des trames où la porte est fermée. Un bruit stationnaire (fenêtre de 1,5 s
/// peu variable : minimum ≥ 0,6 × moyenne et maximum ≤ 1,6 × moyenne) est en plus appris dans
/// deux cas seulement : aucune trame fermée n'est encore connue (un ventilateur ouvre la porte
/// dès le début), ou la porte est ouverte sans interruption depuis 3 s (le bruit a monté :
/// l'ancienne estimation est jetée). La parole, très variable d'une trame à l'autre, ne
/// remplit pas ce critère.
#[derive(Debug, Default)]
pub struct EnergyGate {
    closed: VecDeque<f32>,
    recent: VecDeque<f32>,
    hold: usize,
    /// Trames consécutives où la porte est restée ouverte.
    open_run: usize,
}

impl EnergyGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Renvoie `true` si la trame doit être transmise à la détection de parole.
    pub fn open(&mut self, frame: &[f32]) -> bool {
        let rms = rms(frame);
        if self.recent.len() == STATIONARY_FRAMES {
            self.recent.pop_front();
        }
        self.recent.push_back(rms);
        if self.open_run >= RELEARN_FRAMES && self.stationary_noise().is_some() {
            self.closed.clear();
        }
        let threshold = (self.noise_floor() * NOISE_MARGIN).max(FLOOR_RMS);

        if rms > threshold {
            self.hold = HOLD_FRAMES;
            self.open_run += 1;
            return true;
        }
        if self.hold > 0 {
            self.hold -= 1;
            self.open_run += 1;
            return true;
        }
        self.open_run = 0;
        if self.closed.len() == NOISE_FRAMES {
            self.closed.pop_front();
        }
        self.closed.push_back(rms);
        false
    }

    /// Seuil RMS au-dessus duquel une trame porte une voix à juger (empreinte vocale) : le bruit
    /// de fond × 3 comme la porte, mais plancher −60 dBFS. Absolu (indépendant de la voix la plus
    /// forte) et plus bas que la porte, pour qu'une voix plus faible que celle du propriétaire
    /// soit jugée elle aussi.
    pub fn voiced_threshold(&self) -> f32 {
        (self.noise_floor() * NOISE_MARGIN).max(VOICED_FLOOR_RMS)
    }

    /// Bruit de fond estimé (RMS) : 0 tant que rien n'est appris.
    pub fn noise_floor(&self) -> f32 {
        if !self.closed.is_empty() {
            return mean(&self.closed);
        }
        self.stationary_noise().unwrap_or(0.0)
    }

    /// Moyenne de la fenêtre récente si elle est stationnaire.
    fn stationary_noise(&self) -> Option<f32> {
        if self.recent.len() < STATIONARY_FRAMES {
            return None;
        }
        let avg = mean(&self.recent);
        let min = self.recent.iter().copied().fold(f32::MAX, f32::min);
        let max = self.recent.iter().copied().fold(0.0, f32::max);
        (min >= avg * STATIONARY_MIN_RATIO && max <= avg * STATIONARY_MAX_RATIO).then_some(avg)
    }
}

pub(crate) fn rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt()
}

fn mean(values: &VecDeque<f32>) -> f32 {
    values.iter().sum::<f32>() / values.len() as f32
}
