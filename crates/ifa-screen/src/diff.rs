//! Comparaison d'images : l'action a-t-elle eu un effet, l'écran est-il
//! stable ? Sur des miniatures en niveaux de gris (moyenne par bloc),
//! calculées dans la crate. Logique pure, testée par `tests/diff.rs`.
//!
//! La miniature d'une capture pour le modèle est calculée avec les masques
//! de confidentialité appliqués : un changement dans une fenêtre masquée ne
//! se voit pas.

use std::fmt;

use crate::image::{pixel_boxes, PixelBox, RawFrame};
use crate::types::{Point, Rect};

/// Largeur de la miniature, en cellules.
pub const THUMBNAIL_W: u32 = 160;
/// Hauteur de la miniature, en cellules.
pub const THUMBNAIL_H: u32 = 100;
/// Intervalle entre deux captures pendant l'attente d'un écran stable.
pub const SETTLE_POLL_MS: u64 = 150;
/// Attente maximale d'un écran stable.
pub const SETTLE_MAX_MS: u64 = 2000;

/// Écart de niveau de gris au-delà duquel une cellule a changé.
const CELL_DELTA: u8 = 12;
/// Demi-côté du carré examiné autour du point visé, en points.
const FOCUS_HALF_SIDE: f64 = 96.0;
/// Part de cellules changées sur toute l'image qui suffit.
const GLOBAL_CHANGE: f64 = 0.001;
/// Part de cellules changées autour du point visé qui suffit.
const LOCAL_CHANGE: f64 = 0.02;
/// Part de cellules changées en dessous de laquelle l'écran est stable.
const SETTLED: f64 = 0.0005;

/// Miniature `THUMBNAIL_W × THUMBNAIL_H` en niveaux de gris : chaque cellule
/// est la moyenne d'un bloc de l'image. `region` : zone couverte, en points
/// globaux.
#[derive(Clone, PartialEq)]
pub struct Thumbnail {
    w: u32,
    h: u32,
    gray: Vec<u8>,
    region: Rect,
}

impl Thumbnail {
    pub fn w(&self) -> u32 {
        self.w
    }

    pub fn h(&self) -> u32 {
        self.h
    }

    pub fn region(&self) -> Rect {
        self.region
    }
}

impl fmt::Debug for Thumbnail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Thumbnail")
            .field("w", &self.w)
            .field("h", &self.h)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// Effet d'une action entre deux miniatures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameChange {
    /// Part des cellules changées sur toute l'image.
    pub global_ratio: f64,
    /// Part des cellules changées dans le carré de ±96 points autour du point
    /// visé ; `None` sans point visé ou s'il est hors de l'image.
    pub local_ratio: Option<f64>,
    /// L'action a eu un effet visible (ou l'arbre d'accessibilité a changé).
    pub changed: bool,
}

/// Miniature de `frame`, sans masque.
pub fn thumbnail(frame: &RawFrame) -> Thumbnail {
    build(frame, &[])
}

/// Miniature de `frame`, les zones `mask` (points globaux) comptées en noir.
/// Un masque invalide noircit toute l'image (jamais de fuite).
pub(crate) fn masked_thumbnail(frame: &RawFrame, mask: &[Rect]) -> Thumbnail {
    match pixel_boxes(frame, mask) {
        Ok(boxes) => build(frame, &boxes),
        Err(_) => Thumbnail {
            w: THUMBNAIL_W,
            h: THUMBNAIL_H,
            gray: vec![0; (THUMBNAIL_W * THUMBNAIL_H) as usize],
            region: frame.region(),
        },
    }
}

/// Bornes en pixels de la cellule `i` sur `n`, pour un côté de `len` pixels :
/// au moins un pixel, même quand l'image est plus petite que la miniature.
fn cell_span(i: u32, n: u32, len: u32) -> (u32, u32) {
    let start = (u64::from(i) * u64::from(len) / u64::from(n)) as u32;
    let end = (u64::from(i + 1) * u64::from(len) / u64::from(n)) as u32;
    let start = start.min(len - 1);
    (start, end.max(start + 1))
}

fn build(frame: &RawFrame, boxes: &[PixelBox]) -> Thumbnail {
    let (fw, fh) = (frame.width(), frame.height());
    let bgra = frame.bgra();
    // Niveau de gris de chaque pixel (BT.601), masques en noir.
    let mut luma: Vec<u8> = bgra
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            let v = 299 * u32::from(p[2]) + 587 * u32::from(p[1]) + 114 * u32::from(p[0]);
            ((v + 500) / 1000) as u8
        })
        .collect();
    for b in boxes {
        for y in b.y0..b.y1 {
            let row = (y * fw) as usize;
            luma[row + b.x0 as usize..row + b.x1 as usize].fill(0);
        }
    }

    let mut gray = Vec::with_capacity((THUMBNAIL_W * THUMBNAIL_H) as usize);
    for cy in 0..THUMBNAIL_H {
        let (y0, y1) = cell_span(cy, THUMBNAIL_H, fh);
        for cx in 0..THUMBNAIL_W {
            let (x0, x1) = cell_span(cx, THUMBNAIL_W, fw);
            let mut sum: u64 = 0;
            for y in y0..y1 {
                let row = (y * fw) as usize;
                sum += luma[row + x0 as usize..row + x1 as usize]
                    .iter()
                    .map(|&v| u64::from(v))
                    .sum::<u64>();
            }
            let count = u64::from(x1 - x0) * u64::from(y1 - y0);
            gray.push(((sum + count / 2) / count) as u8);
        }
    }
    Thumbnail {
        w: THUMBNAIL_W,
        h: THUMBNAIL_H,
        gray,
        region: frame.region(),
    }
}

/// Cellules changées (`|Δ| > 12`), ou `None` si les miniatures ne couvrent
/// pas la même zone (fenêtre déplacée, autre écran).
fn changed_cells(before: &Thumbnail, after: &Thumbnail) -> Option<Vec<bool>> {
    let comparable = before.region == after.region
        && (before.w, before.h) == (after.w, after.h)
        && before.gray.len() == after.gray.len();
    comparable.then(|| {
        before
            .gray
            .iter()
            .zip(&after.gray)
            .map(|(a, b)| a.abs_diff(*b) > CELL_DELTA)
            .collect()
    })
}

fn ratio(changed: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        changed as f64 / total as f64
    }
}

/// Part des cellules changées dont le centre est dans le carré de ±96 points
/// autour de `focus` ; `None` si aucune cellule n'y est.
fn local_ratio(t: &Thumbnail, cells: &[bool], focus: Point) -> Option<f64> {
    let cell_w = t.region.w / f64::from(t.w);
    let cell_h = t.region.h / f64::from(t.h);
    // Indices des cellules dont le centre est dans [c - 96, c + 96].
    let range = |origin: f64, size: f64, center: f64, n: u32| {
        let lo = ((center - FOCUS_HALF_SIDE - origin) / size - 0.5).ceil();
        let hi = ((center + FOCUS_HALF_SIDE - origin) / size - 0.5).floor();
        let lo = lo.max(0.0);
        let hi = hi.min(f64::from(n) - 1.0);
        (lo <= hi).then_some((lo as u32, hi as u32))
    };
    let (x0, x1) = range(t.region.x, cell_w, focus.x, t.w)?;
    let (y0, y1) = range(t.region.y, cell_h, focus.y, t.h)?;
    let mut total = 0;
    let mut changed = 0;
    for y in y0..=y1 {
        for x in x0..=x1 {
            total += 1;
            changed += usize::from(cells[(y * t.w + x) as usize]);
        }
    }
    Some(ratio(changed, total))
}

/// L'action a-t-elle eu un effet ? Changé si au moins 0,1 % des cellules ont
/// changé, ou 2 % autour de `focus` (point visé, points globaux), ou si
/// l'arbre d'accessibilité a changé (`ax_changed`). Deux miniatures de zones
/// différentes (fenêtre déplacée) : changé.
pub fn frame_change(
    before: &Thumbnail,
    after: &Thumbnail,
    focus: Option<Point>,
    ax_changed: bool,
) -> FrameChange {
    let Some(cells) = changed_cells(before, after) else {
        return FrameChange {
            global_ratio: 1.0,
            local_ratio: None,
            changed: true,
        };
    };
    let global_ratio = ratio(cells.iter().filter(|&&c| c).count(), cells.len());
    let local_ratio = focus.and_then(|p| local_ratio(after, &cells, p));
    let changed = global_ratio >= GLOBAL_CHANGE
        || local_ratio.is_some_and(|r| r >= LOCAL_CHANGE)
        || ax_changed;
    FrameChange {
        global_ratio,
        local_ratio,
        changed,
    }
}

/// L'écran est stable : moins de 0,05 % des cellules ont changé entre deux
/// captures successives de la même zone.
pub fn is_settled(prev: &Thumbnail, cur: &Thumbnail) -> bool {
    changed_cells(prev, cur)
        .is_some_and(|cells| ratio(cells.iter().filter(|&&c| c).count(), cells.len()) < SETTLED)
}
