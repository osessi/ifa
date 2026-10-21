//! Annulation d'écho avec référence : retire du micro la voix d'Ifa telle qu'elle revient des
//! haut-parleurs, pour entendre « Fa, stop » pendant qu'Ifa parle.
//!
//! Filtre adaptatif linéaire seul, sans suppresseur d'écho résiduel : le suppresseur d'AEC3
//! (réglage par défaut) effaçait aussi la voix de l'utilisateur pendant la double parole, ce
//! qui rendait l'interruption impossible (docs/spikes/2026-10-voice.md §6).
//!
//! # Algorithme
//!
//! MDF (*multidelay block frequency-domain*, l'algorithme de Speex), écrit en Rust : aucune
//! bibliothèque système. La queue (300 ms par défaut) est découpée en `M` partitions d'une
//! trame ; FFT de deux trames, chevauchement-conservation :
//!
//! - spectre `X₀` de `[trame de référence précédente, trame courante]`, écho estimé
//!   `Y = Σₖ Wₖ·Xₖ` sur les `M` derniers spectres de référence ;
//! - NLMS normalisé par case de fréquence, `Wₖ += μ·pₖ·conj(Xₖ)·E / (Σⱼ|Xⱼ|² + δ)`, avec un pas
//!   proportionnel `pₖ` à l'énergie de chaque partition (comme Speex : la plus grande part de
//!   l'écho tient dans les premières partitions, qui convergent plus vite) ;
//! - contrainte de causalité (seconde moitié de la réponse de chaque partition mise à zéro) à
//!   chaque trame ;
//! - deux filtres : celui d'arrière-plan s'adapte, celui de premier plan produit la sortie et
//!   n'en reçoit une copie que si elle annule mieux. Pendant la double parole, la voix de
//!   l'utilisateur fait diverger l'arrière-plan, qui repart alors du premier plan au lieu de
//!   dégrader la sortie ;
//! - pas effectif de chaque case (somme sur les partitions) plafonné à 1 ;
//! - garde-fou : la sortie d'une trame ne dépasse jamais le micro de plus de 0,5 dB (sinon le
//!   micro ressort tel quel) ; un excès durable pendant la lecture (chemin d'écho changé : casque branché, volume
//!   baissé) réinitialise les filtres. Échantillons non finis comptés pour 0.
//!
//! Mesures (tests/aec.rs, écho synthétique, Mac Intel, version optimisée) : réduction d'écho
//! de 15 dB sur la seconde moitié d'une phrase de 4,4 s, moins de 0,1 ms de calcul par trame
//! de 32 ms ; « Fa, stop » dit par-dessus l'écho à 0 et +6 dB est entendu après annulation, pas
//! sur le micro brut.
//!
//! # Référence
//!
//! `reference` est ce que le lecteur a joué sur la fenêtre de capture de la trame micro
//! ([`RefTap::pull`](crate::tts::RefTap::pull) avec l'instant de
//! [`AudioSource::next_frame_timed`](crate::AudioSource::next_frame_timed)) : l'écho la suit du
//! trajet acoustique, que la queue absorbe ; la fenêtre est avancée de [`AEC_REF_LEAD`] pour
//! rester causale si l'horodatage de la lecture est un peu en retard. Quand rien n'a été joué
//! depuis 500 ms, l'annulation est au repos : la trame micro ressort telle quelle, sans calcul.

use crate::{VoiceError, SAMPLE_RATE};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Longueur d'écho couverte par défaut (trajet direct et réverbération d'une pièce).
pub const AEC_TAIL_MS: u32 = 300;
/// Avance donnée à la référence sur la trame micro : la fenêtre de référence commence 5 ms
/// après l'instant de capture ([`reference_start`]). Le filtre ne modélise qu'un écho
/// postérieur à la référence (causal) ; si l'horodatage de la lecture est en retard sur celui
/// du micro (latence de sortie mal annoncée, recalage), l'écho précéderait sa référence et ne
/// serait pas annulé. Ces 5 ms de coefficients « en avance » absorbent ce retard, au prix de
/// 5 ms de queue en moins.
pub const AEC_REF_LEAD: Duration = Duration::from_millis(5);

/// Silence de la référence au-delà duquel l'annulation se met au repos.
const IDLE_AFTER_MS: u32 = 500;
/// Pas d'adaptation du NLMS (0 < μ < 2). Mesuré : 0,5 converge trop lentement sur la parole,
/// 1,0 et au-delà laissent plus d'écho résiduel.
const STEP: f32 = 0.7;
/// Plancher de puissance de la référence (−60 dBFS par échantillon) : pas d'adaptation sur les
/// cases où rien n'est joué.
const POWER_FLOOR: f32 = 1e-6;
/// Part uniforme du pas proportionnel (fraction de la partition la plus énergique), pour que
/// les partitions encore vides s'adaptent aussi.
const PROP_FLOOR: f32 = 0.1;
/// Lissage des énergies d'erreur des deux filtres.
const ERR_SMOOTHING: f32 = 0.5;
/// L'arrière-plan est recopié vers le premier plan quand son erreur est en dessous de cette
/// fraction de celle du premier plan.
const COPY_RATIO: f32 = 0.8;
/// L'arrière-plan a divergé (double parole) quand son erreur dépasse celle du premier plan de
/// ce facteur : il repart du premier plan.
const RESET_RATIO: f32 = 2.0;
/// Pas effectif maximal d'une case de fréquence (somme sur les partitions) : au-delà de 1, une
/// partition dominante (pas proportionnel) rendrait le NLMS instable.
const MAX_STEP: f32 = 1.0;
/// Sortie lissée plus forte que le micro lissé de ce facteur (3 dB) pendant
/// [`LOUDER_FRAMES`] trames : le filtre ajoute de l'écho au lieu d'en retirer (chemin d'écho
/// changé : casque branché, volume baissé), il est réinitialisé.
const LOUDER_RATIO: f32 = 2.0;
/// Sortie d'une trame plus forte que le micro de ce facteur (0,5 dB) : le micro ressort tel
/// quel pour cette trame. Une marge plutôt que 1 : pendant la double parole, voix et écho
/// peuvent se compenser dans une trame, le micro est alors plus faible que la voix seule.
const PASS_RATIO: f32 = 1.12;
/// Plancher d'énergie par échantillon (−80 dBFS) de cette comparaison, contre le bruit de calcul
/// dans le silence.
const LOUDER_FLOOR: f32 = 1e-8;
/// Trames consécutives où la sortie lissée dépasse le micro lissé avant de réinitialiser les
/// filtres.
const LOUDER_FRAMES: u32 = 3;
/// Le filtre a convergé quand la sortie lissée est au moins 10 dB sous le micro lissé...
const CONVERGED_RATIO: f32 = 10.0;
/// ... pendant ce nombre de trames consécutives de lecture (160 ms) ...
const CONVERGED_FRAMES: u32 = 5;
/// ... avec un micro au-dessus de −60 dBFS par échantillon (pas sur les silences).
const CONVERGED_FLOOR: f32 = 1e-6;
/// Lissage (par trame) des énergies du garde-fou : environ 5 trames (160 ms).
const GUARD_SMOOTHING: f32 = 0.8;

/// Début de la fenêtre de référence à lire ([`RefTap::pull`](crate::tts::RefTap::pull)) pour une
/// trame micro capturée à `captured_at` : `captured_at + `[`AEC_REF_LEAD`].
pub fn reference_start(captured_at: Instant) -> Instant {
    captured_at + AEC_REF_LEAD
}

/// Annulation d'écho par filtre adaptatif dans le domaine fréquentiel (MDF).
pub struct EchoCanceller {
    /// Taille d'une trame (et d'une partition).
    n: usize,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    /// Spectres (cases 0..=n) des `M` derniers blocs de référence ; `history[head]` est le plus
    /// récent, `history[(head + k) % M]` a `k` trames de retard.
    history: Vec<Vec<Complex32>>,
    head: usize,
    /// Trame de référence précédente.
    prev_ref: Vec<f32>,
    /// Filtres de premier plan (sortie) et d'arrière-plan (adaptation), par partition.
    fore: Vec<Vec<Complex32>>,
    back: Vec<Vec<Complex32>>,
    /// Énergies lissées de l'erreur de chaque filtre.
    fore_err: f32,
    back_err: f32,
    /// Trames consécutives où la sortie lissée dépassait le micro lissé.
    louder: u32,
    /// Le filtre annule l'écho de la pièce (voir [`converged`](Self::converged)).
    converged: bool,
    /// Trames de lecture consécutives où la sortie est restée 10 dB sous le micro.
    converge_run: u32,
    /// Énergies lissées du micro et de la sortie du filtre (garde-fou).
    mic_s: f32,
    out_s: f32,
    /// Échantillons de référence muets depuis le dernier échantillon joué.
    silent: usize,
    idle_after: usize,
    // Tampons de travail.
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    power: Vec<f32>,
    grad: Vec<Complex32>,
    prop: Vec<f32>,
    fore_e: Vec<f32>,
    back_e: Vec<f32>,
    /// Trames d'entrée nettoyées (échantillons non finis mis à 0).
    mic: Vec<f32>,
    reference: Vec<f32>,
}

impl EchoCanceller {
    /// `frame` : taille des trames passées à [`process`](Self::process) ; `tail_ms` : longueur
    /// d'écho couverte ([`AEC_TAIL_MS`] par défaut).
    pub fn new(frame: usize, tail_ms: u32) -> Result<Self, VoiceError> {
        if frame == 0 || tail_ms == 0 {
            return Err(VoiceError::Audio(format!(
                "annulation d'écho : trame ({frame}) et queue ({tail_ms} ms) doivent être non nulles"
            )));
        }
        let tail = (tail_ms as usize * SAMPLE_RATE as usize).div_ceil(1000);
        let m = tail.div_ceil(frame);
        let bins = frame + 1;
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(2 * frame);
        let ifft = planner.plan_fft_inverse(2 * frame);
        let scratch_len = fft
            .get_inplace_scratch_len()
            .max(ifft.get_inplace_scratch_len());
        let zeros = || vec![vec![Complex32::default(); bins]; m];
        Ok(Self {
            n: frame,
            fft,
            ifft,
            history: zeros(),
            head: 0,
            prev_ref: vec![0.0; frame],
            fore: zeros(),
            back: zeros(),
            fore_err: 0.0,
            back_err: 0.0,
            louder: 0,
            converged: false,
            converge_run: 0,
            mic_s: 0.0,
            out_s: 0.0,
            silent: usize::MAX,
            idle_after: (IDLE_AFTER_MS as usize * SAMPLE_RATE as usize).div_ceil(1000),
            buf: vec![Complex32::default(); 2 * frame],
            scratch: vec![Complex32::default(); scratch_len],
            power: vec![0.0; bins],
            grad: vec![Complex32::default(); bins],
            prop: vec![0.0; m],
            fore_e: vec![0.0; frame],
            back_e: vec![0.0; frame],
            mic: vec![0.0; frame],
            reference: vec![0.0; frame],
        })
    }

    /// Le filtre a convergé : pendant une lecture, la sortie lissée est restée au moins 10 dB
    /// sous le micro lissé pendant 160 ms. L'état est gardé d'une lecture à l'autre (mise au
    /// repos comprise : la pièce n'a pas changé) et perdu seulement quand les filtres sont
    /// réinitialisés (chemin d'écho changé). Avant convergence, l'écho d'Ifa passe presque
    /// intact.
    pub fn converged(&self) -> bool {
        self.converged
    }

    /// Une référence a été jouée il y a moins de 500 ms : l'annulation calcule.
    pub fn active(&self) -> bool {
        self.silent < self.idle_after
    }

    /// Retire de `mic` l'écho de `reference` (fenêtre lue à [`reference_start`]). Les échantillons non finis (micro ou référence) comptent pour 0.
    ///
    /// Une trame micro d'une autre taille que `frame` ressort telle quelle (nettoyée) : le
    /// temps passe quand même (la référence lue sur sa durée fait avancer le compteur de
    /// repos), mais la continuité de la référence est rompue et son historique vidé. Une
    /// référence plus courte que la trame est complétée de zéros, plus longue tronquée.
    pub fn process(&mut self, mic: &[f32], reference: &[f32]) -> Vec<f32> {
        let n = self.n;
        let len = mic.len();
        let reference = &reference[..reference.len().min(len)];
        let was_active = self.active();
        self.silent = match reference.iter().rposition(|s| s.is_finite() && *s != 0.0) {
            Some(last) => len - 1 - last,
            None => self.silent.saturating_add(len),
        };
        if len != n || !self.active() {
            if was_active {
                self.rest();
            }
            return mic.iter().map(|&s| finite(s)).collect();
        }
        for (dst, &s) in self.mic.iter_mut().zip(mic) {
            *dst = finite(s);
        }
        self.reference.fill(0.0);
        for (dst, &s) in self.reference.iter_mut().zip(reference) {
            *dst = finite(s);
        }
        self.push_reference();

        self.estimate(true);
        for ((e, &m), y) in self.fore_e.iter_mut().zip(&self.mic).zip(&self.buf[n..]) {
            *e = m - y.re;
        }
        self.estimate(false);
        for ((e, &m), y) in self.back_e.iter_mut().zip(&self.mic).zip(&self.buf[n..]) {
            *e = m - y.re;
        }
        let smooth = |acc: f32, e: &[f32]| ERR_SMOOTHING * acc + (1.0 - ERR_SMOOTHING) * energy(e);
        self.fore_err = smooth(self.fore_err, &self.fore_e);
        self.back_err = smooth(self.back_err, &self.back_e);
        if !self.fore_err.is_finite() {
            // Ne devrait pas arriver (entrées nettoyées) : on repart de zéro.
            self.clear_filters();
            return self.mic.clone();
        }
        if !self.back_err.is_finite() {
            self.back_from_fore();
        }

        let use_back = self.back_err < COPY_RATIO * self.fore_err;
        if use_back {
            for (f, b) in self.fore.iter_mut().zip(&self.back) {
                f.copy_from_slice(b);
            }
            self.fore_err = self.back_err;
        }
        let out = if use_back { &self.back_e } else { &self.fore_e };

        // Garde-fou : un filtre qui rend la sortie plus forte que le micro ajoute de l'écho.
        // Sur une trame, le micro ressort alors tel quel (la sortie ne dépasse jamais le micro
        // de plus de 0,5 dB). Si l'excès dure
        // (énergies lissées) alors que la référence joue, le chemin d'écho a changé (casque
        // branché, volume baissé) : les filtres repartent, de l'arrière-plan s'il fait mieux
        // que le micro, sinon de zéro. En fin de rafale (micro quasi muet, queue du filtre) ou
        // en début de convergence, l'excès est bref : pas de réinitialisation.
        let mic_energy = energy(&self.mic);
        let out_energy = energy(out);
        let floor = LOUDER_FLOOR * n as f32;
        self.mic_s = GUARD_SMOOTHING * self.mic_s + (1.0 - GUARD_SMOOTHING) * mic_energy;
        self.out_s = GUARD_SMOOTHING * self.out_s + (1.0 - GUARD_SMOOTHING) * out_energy;
        let playing = energy(&self.reference) > floor;
        if playing && self.out_s > LOUDER_RATIO * self.mic_s + floor {
            self.louder += 1;
        } else {
            self.louder = 0;
        }
        let out = if out_energy > PASS_RATIO * mic_energy + floor {
            self.mic.clone()
        } else {
            out.clone()
        };
        if playing && self.mic_s > CONVERGED_FLOOR * n as f32 {
            if self.out_s * CONVERGED_RATIO <= self.mic_s {
                self.converge_run += 1;
                if self.converge_run >= CONVERGED_FRAMES {
                    self.converged = true;
                }
            } else {
                self.converge_run = 0;
            }
        }
        if self.louder >= LOUDER_FRAMES {
            if energy(&self.back_e) < mic_energy {
                for (f, b) in self.fore.iter_mut().zip(&self.back) {
                    f.copy_from_slice(b);
                }
                self.fore_err = self.back_err;
            } else {
                self.clear_filters();
            }
            self.louder = 0;
            self.out_s = self.mic_s;
            return out;
        }

        if self.back_err > RESET_RATIO * self.fore_err {
            self.back_from_fore();
        } else {
            self.adapt();
        }
        out
    }

    /// L'arrière-plan repart du premier plan (divergence).
    fn back_from_fore(&mut self) {
        for (b, f) in self.back.iter_mut().zip(&self.fore) {
            b.copy_from_slice(f);
        }
        self.back_err = self.fore_err;
    }

    /// Filtres remis à zéro (chemin d'écho inconnu).
    fn clear_filters(&mut self) {
        for w in self.fore.iter_mut().chain(self.back.iter_mut()) {
            w.fill(Complex32::default());
        }
        self.fore_err = 0.0;
        self.back_err = 0.0;
        self.louder = 0;
        self.converged = false;
        self.converge_run = 0;
    }

    /// Mise au repos : l'historique de la référence est vidé (rien n'a été joué), le filtre est
    /// gardé (la pièce n'a pas changé) pour repartir aussitôt.
    fn rest(&mut self) {
        for x in &mut self.history {
            x.fill(Complex32::default());
        }
        self.prev_ref.fill(0.0);
        self.fore_err = 0.0;
        self.back_err = 0.0;
        self.louder = 0;
        self.converge_run = 0;
        self.mic_s = 0.0;
        self.out_s = 0.0;
    }

    fn forward(&mut self) {
        self.fft
            .process_with_scratch(&mut self.buf, &mut self.scratch);
    }

    /// FFT inverse, normalisée (÷ 2n).
    fn inverse(&mut self) {
        self.ifft
            .process_with_scratch(&mut self.buf, &mut self.scratch);
        let scale = 1.0 / self.buf.len() as f32;
        for c in &mut self.buf {
            *c *= scale;
        }
    }

    /// Complète les cases n+1..2n par symétrie hermitienne (signal réel).
    fn mirror(&mut self) {
        let n = self.n;
        for f in 1..n {
            self.buf[2 * n - f] = self.buf[f].conj();
        }
        self.buf[0].im = 0.0;
        self.buf[n].im = 0.0;
    }

    /// Spectre de `[référence précédente, référence courante]` en tête de l'historique.
    fn push_reference(&mut self) {
        let n = self.n;
        for (dst, &s) in self
            .buf
            .iter_mut()
            .zip(self.prev_ref.iter().chain(&self.reference))
        {
            *dst = Complex32::new(s, 0.0);
        }
        self.prev_ref.copy_from_slice(&self.reference);
        self.forward();
        let m = self.history.len();
        self.head = (self.head + m - 1) % m;
        self.history[self.head].copy_from_slice(&self.buf[..=n]);
    }

    /// Écho estimé de la trame courante par le filtre de premier plan (`fore`) ou
    /// d'arrière-plan : dans `buf[n..]` (parties réelles).
    fn estimate(&mut self, fore: bool) {
        let n = self.n;
        let m = self.history.len();
        self.buf.fill(Complex32::default());
        let filter = if fore { &self.fore } else { &self.back };
        for (k, w) in filter.iter().enumerate() {
            let x = &self.history[(self.head + k) % m];
            for ((y, &w), &x) in self.buf[..=n].iter_mut().zip(w).zip(x) {
                *y += w * x;
            }
        }
        self.mirror();
        self.inverse();
    }

    /// NLMS de l'arrière-plan sur son erreur de la trame courante (`back_e`).
    fn adapt(&mut self) {
        let n = self.n;
        let m = self.history.len();
        self.buf[..n].fill(Complex32::default());
        for (dst, &v) in self.buf[n..].iter_mut().zip(&self.back_e) {
            *dst = Complex32::new(v, 0.0);
        }
        self.forward();

        // Normalisation par case : énergie de la référence sur toute la queue.
        self.power.fill(POWER_FLOOR * (2 * n * m) as f32);
        for x in &self.history {
            for (p, x) in self.power.iter_mut().zip(x) {
                *p += x.norm_sqr();
            }
        }
        for ((g, &err), &p) in self.grad.iter_mut().zip(&self.buf[..=n]).zip(&self.power) {
            *g = err / p;
        }

        // Pas proportionnel : moyenne 1 sur les partitions.
        for (p, w) in self.prop.iter_mut().zip(&self.back) {
            *p = w.iter().map(|c| c.norm_sqr()).sum::<f32>().sqrt();
        }
        let max = self.prop.iter().copied().fold(0.0, f32::max);
        if max > 0.0 {
            let mut sum = 0.0;
            for p in &mut self.prop {
                *p += PROP_FLOOR * max;
                sum += *p;
            }
            let norm = m as f32 / sum;
            self.prop.iter_mut().for_each(|p| *p *= norm);
        } else {
            // Filtre vide (départ) : pas uniforme.
            self.prop.fill(1.0);
        }
        for p in &mut self.prop {
            *p *= STEP;
        }
        // Pas effectif d'une case f (réduction de l'erreur a posteriori) :
        // Σₖ μ·pₖ·|Xₖ(f)|² / P(f), plafonné à 1.
        for (f, g) in self.grad.iter_mut().enumerate() {
            let effective: f32 = self
                .history
                .iter()
                .enumerate()
                .map(|(j, x)| self.prop[(j + m - self.head) % m] * x[f].norm_sqr())
                .sum::<f32>()
                / self.power[f];
            if effective > MAX_STEP {
                *g *= MAX_STEP / effective;
            }
        }

        for k in 0..m {
            let x = &self.history[(self.head + k) % m];
            let step = self.prop[k];
            for ((w, &x), &g) in self.back[k].iter_mut().zip(x).zip(&self.grad) {
                *w += x.conj() * g * step;
            }
            self.constrain(k);
        }
    }

    /// Réponse temporelle de la partition `k` de l'arrière-plan limitée à `n` coefficients
    /// (causalité du chevauchement-conservation).
    fn constrain(&mut self, k: usize) {
        let n = self.n;
        self.buf[..=n].copy_from_slice(&self.back[k]);
        self.mirror();
        self.inverse();
        for c in &mut self.buf[..n] {
            c.im = 0.0;
        }
        self.buf[n..].fill(Complex32::default());
        self.forward();
        self.back[k].copy_from_slice(&self.buf[..=n]);
    }
}

fn finite(s: f32) -> f32 {
    if s.is_finite() {
        s
    } else {
        0.0
    }
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum()
}

impl std::fmt::Debug for EchoCanceller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EchoCanceller")
            .field("frame", &self.n)
            .field("partitions", &self.history.len())
            .field("active", &self.active())
            .finish_non_exhaustive()
    }
}
