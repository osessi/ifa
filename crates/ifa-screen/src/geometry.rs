//! Configuration des écrans et conversion entre l'image envoyée au modèle
//! (réduite) et les points globaux Core Graphics. Logique pure.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};

use crate::types::{DisplayInfo, Point, Rect};
use crate::{Result, ScreenError};

/// Grand côté maximal, en pixels, de l'image envoyée au modèle.
pub const MAX_IMAGE_LONG_EDGE: u32 = 1280;

/// Écrans actifs à un instant donné.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayLayout {
    pub displays: Vec<DisplayInfo>,
}

impl DisplayLayout {
    /// Empreinte de la configuration (identifiants, bornes, pixels, échelles,
    /// écran principal), indépendante de l'ordre de la liste. Deux
    /// configurations différentes donnent, en pratique, deux empreintes
    /// différentes : un instantané pris sous une autre empreinte est périmé.
    /// Stable dans un même processus seulement (à ne pas enregistrer).
    pub fn fingerprint(&self) -> u64 {
        let mut displays: Vec<&DisplayInfo> = self.displays.iter().collect();
        displays.sort_by_key(|d| d.id);
        let mut h = DefaultHasher::new();
        displays.len().hash(&mut h);
        for d in displays {
            d.id.hash(&mut h);
            for v in [d.bounds.x, d.bounds.y, d.bounds.w, d.bounds.h, d.scale] {
                // `+ 0.0` confond -0.0 et 0.0, qui désignent la même position.
                (v + 0.0).to_bits().hash(&mut h);
            }
            d.pixel_w.hash(&mut h);
            d.pixel_h.hash(&mut h);
            d.is_main.hash(&mut h);
        }
        h.finish()
    }

    /// Écran qui contient `p` (bord droit et bas exclus).
    pub fn display_at(&self, p: Point) -> Option<&DisplayInfo> {
        self.displays.iter().find(|d| d.bounds.contains(p))
    }
}

/// Source de la configuration des écrans. La lecture ne demande aucune
/// autorisation.
pub trait DisplaySource: Send + Sync {
    fn layout(&self) -> Result<DisplayLayout>;
}

/// Repère d'une image envoyée au modèle : la région capturée (en points
/// globaux), la taille de l'image et l'empreinte des écrans au moment de la
/// capture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageSpace {
    pub region: Rect,
    pub image_w: u32,
    pub image_h: u32,
    pub layout_fingerprint: u64,
}

impl ImageSpace {
    /// Point de l'image (en pixels, `0 ≤ x < image_w`, `0 ≤ y < image_h`) vers
    /// les points globaux. Hors de l'image (ou non fini) : `OutOfBounds`.
    ///
    /// Une coordonnée entière désigne le **coin** haut-gauche d'un pixel, pas
    /// son centre : `(0, 0)` est le coin de la région ; le centre du premier
    /// pixel est `(0.5, 0.5)`.
    pub fn to_global(&self, px: Point) -> Result<Point> {
        let (w, h) = (f64::from(self.image_w), f64::from(self.image_h));
        let inside = px.x >= 0.0 && px.x < w && px.y >= 0.0 && px.y < h;
        if !inside {
            return Err(ScreenError::OutOfBounds);
        }
        Ok(Point {
            x: self.region.x + px.x * self.region.w / w,
            y: self.region.y + px.y * self.region.h / h,
        })
    }

    /// Point global vers l'image, ou `None` s'il est hors de la région capturée.
    /// Même convention que [`ImageSpace::to_global`] : le résultat entier
    /// désigne le coin d'un pixel, pas son centre.
    pub fn to_image(&self, p: Point) -> Option<Point> {
        if self.image_w == 0 || self.image_h == 0 || !self.region.contains(p) {
            return None;
        }
        Some(Point {
            x: (p.x - self.region.x) * f64::from(self.image_w) / self.region.w,
            y: (p.y - self.region.y) * f64::from(self.image_h) / self.region.h,
        })
    }
}

/// Taille de l'image envoyée pour `region` : pixels natifs (`region × scale`),
/// réduits en gardant les proportions pour que le grand côté soit au plus
/// `max_long_edge` ; jamais agrandis. Une région vide, ou dont la taille
/// native n'est pas finie (NaN, infini, débordement), donne `(0, 0)`.
pub fn fit(region: Rect, scale: f64, max_long_edge: u32) -> (u32, u32) {
    let (w, h) = (region.w * scale, region.h * scale);
    if !w.is_finite() || !h.is_finite() {
        return (0, 0);
    }
    // Conversions saturantes : négatif → 0, valeurs énormes → u32::MAX.
    let native_w = w.round() as u32;
    let native_h = h.round() as u32;
    if native_w == 0 || native_h == 0 {
        return (0, 0);
    }
    let long = native_w.max(native_h);
    if long <= max_long_edge {
        return (native_w, native_h);
    }
    let shrink = |side: u32| -> u32 {
        if side == long {
            max_long_edge.max(1)
        } else {
            ((f64::from(side) * f64::from(max_long_edge) / f64::from(long)).round() as u32).max(1)
        }
    };
    (shrink(native_w), shrink(native_h))
}
