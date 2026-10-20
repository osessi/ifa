//! Porte d'énergie : réveille Silero seulement quand le signal dépasse le bruit de fond.

use std::collections::VecDeque;

/// Fenêtre de la moyenne du bruit (trames fermées) : 3 s.
const NOISE_FRAMES: usize = 94;
/// Fenêtre de détection d'un bruit stationnaire (ventilateur…) : 1,5 s.
const STATIONARY_FRAMES: usize = 47;
/// Une fenêtre est stationnaire si son minimum vaut au moins cette part de sa moyenne :
/// la parole a des creux, un bruit continu non.
const STATIONARY_MIN_RATIO: f32 = 0.6;
/// La porte reste ouverte 1 s après la dernière trame au-dessus du seuil.
const HOLD_FRAMES: usize = 32;
/// Multiplicateur du bruit de fond pour obtenir le seuil.
const NOISE_MARGIN: f32 = 3.0;
/// Plancher du seuil : −50 dBFS.
const FLOOR_RMS: f32 = 0.003_162_277_7;

/// Seuil adaptatif sur l'énergie RMS des trames.
///
/// Le seuil vaut le bruit de fond estimé × 3 (plancher −50 dBFS). Le bruit est la moyenne
/// glissante (3 s) des trames où la porte est fermée. Tant qu'aucune trame n'a été fermée
/// (un ventilateur ouvre la porte dès le début), un bruit stationnaire sur 1,5 s est aussi
/// appris, ce qui permet à la porte de se refermer.
#[derive(Debug, Default)]
pub struct EnergyGate {
    closed: VecDeque<f32>,
    recent: VecDeque<f32>,
    hold: usize,
}

impl EnergyGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Renvoie `true` si la trame doit être transmise à la détection de parole.
    pub fn open(&mut self, frame: &[f32]) -> bool {
        let rms = rms(frame);
        let threshold = (self.noise() * NOISE_MARGIN).max(FLOOR_RMS);
        if self.recent.len() == STATIONARY_FRAMES {
            self.recent.pop_front();
        }
        self.recent.push_back(rms);

        if rms > threshold {
            self.hold = HOLD_FRAMES;
            return true;
        }
        if self.hold > 0 {
            self.hold -= 1;
            return true;
        }
        if self.closed.len() == NOISE_FRAMES {
            self.closed.pop_front();
        }
        self.closed.push_back(rms);
        false
    }

    /// Bruit de fond estimé (RMS) : 0 tant que rien n'est appris.
    fn noise(&self) -> f32 {
        if !self.closed.is_empty() {
            return mean(&self.closed);
        }
        if self.recent.len() == STATIONARY_FRAMES {
            let avg = mean(&self.recent);
            let min = self.recent.iter().copied().fold(f32::MAX, f32::min);
            if min >= avg * STATIONARY_MIN_RATIO {
                return avg;
            }
        }
        0.0
    }
}

fn rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt()
}

fn mean(values: &VecDeque<f32>) -> f32 {
    values.iter().sum::<f32>() / values.len() as f32
}
