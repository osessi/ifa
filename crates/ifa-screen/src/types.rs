//! Types partagés : géométrie, écrans, applications, autorisations.

use serde::{Deserialize, Serialize};

/// Point en points globaux Core Graphics (origine en haut à gauche de l'écran
/// principal, y vers le bas).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// Rectangle en points globaux Core Graphics. `w` et `h` sont positifs ou nuls :
/// [`Rect::new`] et la désérialisation normalisent une taille négative (le
/// même rectangle, décrit depuis le coin opposé).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawRect")]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Forme reçue en JSON, avant normalisation.
#[derive(Deserialize)]
struct RawRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl From<RawRect> for Rect {
    fn from(r: RawRect) -> Self {
        Rect::new(r.x, r.y, r.w, r.h)
    }
}

impl Rect {
    /// Rectangle normalisé : une dimension négative déplace l'origine.
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }.normalized()
    }

    /// Même rectangle avec `w` et `h` positifs ou nuls (utile après une
    /// construction par littéral).
    pub fn normalized(self) -> Self {
        let (x, w) = if self.w < 0.0 {
            (self.x + self.w, -self.w)
        } else {
            (self.x, self.w)
        };
        let (y, h) = if self.h < 0.0 {
            (self.y + self.h, -self.h)
        } else {
            (self.y, self.h)
        };
        Self { x, y, w, h }
    }

    fn right(&self) -> f64 {
        self.x + self.w
    }

    fn bottom(&self) -> f64 {
        self.y + self.h
    }

    /// Vrai si `p` est dans le rectangle (bord gauche et haut inclus, bord
    /// droit et bas exclus, pour qu'un point n'appartienne qu'à un écran).
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    pub fn center(&self) -> Point {
        Point {
            x: self.x + self.w / 2.0,
            y: self.y + self.h / 2.0,
        }
    }

    /// Vrai si les deux rectangles partagent une surface non nulle.
    pub fn intersects(&self, other: &Rect) -> bool {
        self.intersection(other).is_some()
    }

    /// Partie commune, ou `None` si elle est vide.
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
    }
}

/// Écran actif. `bounds` en points globaux Core Graphics ; `pixel_w` et
/// `pixel_h` en pixels natifs du mode courant ; `scale` = pixels par point
/// (2 sur un écran Retina).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInfo {
    pub id: u32,
    pub bounds: Rect,
    pub pixel_w: u32,
    pub pixel_h: u32,
    pub scale: f64,
    pub is_main: bool,
}

impl DisplayInfo {
    /// Écran décrit par ses bornes en points et ses pixels natifs ; l'échelle
    /// en est déduite (1 si l'une des deux largeurs est inconnue).
    pub fn from_native(id: u32, bounds: Rect, pixel_w: u32, pixel_h: u32, is_main: bool) -> Self {
        let scale = if bounds.w > 0.0 && pixel_w > 0 {
            f64::from(pixel_w) / bounds.w
        } else {
            1.0
        };
        Self {
            id,
            bounds,
            pixel_w,
            pixel_h,
            scale,
            is_main,
        }
    }
}

/// Application en cours d'exécution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub pid: i32,
    pub bundle_id: Option<String>,
    pub name: String,
}

/// Fenêtre à l'écran, telle que listée par le système (de l'avant vers
/// l'arrière). `title` vaut `None` quand il est inconnu : sur macOS, le titre
/// n'est lu qu'avec l'Enregistrement de l'écran.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub id: u32,
    pub owner: AppInfo,
    pub bounds: Rect,
    /// Niveau de la fenêtre : 0 pour une fenêtre ordinaire, plus haut pour
    /// les menus, bulles et panneaux flottants.
    pub layer: i32,
    pub title: Option<String>,
    pub on_screen: bool,
}

/// Autorisation système nécessaire au contrôle de la machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Permission {
    ScreenRecording,
    Accessibility,
}

impl Permission {
    /// Nom affiché à l'utilisateur (celui des Réglages Système).
    pub fn label_fr(self) -> &'static str {
        match self {
            Permission::ScreenRecording => "Enregistrement de l'écran",
            Permission::Accessibility => "Accessibilité",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionState {
    Granted,
    Denied,
    /// Système sans implémentation (Windows et Linux jusqu'à l'étape 11).
    Unsupported,
}

/// État des autorisations, lu sans jamais afficher d'invite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionStatus {
    pub screen_recording: PermissionState,
    pub accessibility: PermissionState,
}

impl PermissionStatus {
    pub fn get(&self, p: Permission) -> PermissionState {
        match p {
            Permission::ScreenRecording => self.screen_recording,
            Permission::Accessibility => self.accessibility,
        }
    }

    pub fn set(&mut self, p: Permission, state: PermissionState) {
        match p {
            Permission::ScreenRecording => self.screen_recording = state,
            Permission::Accessibility => self.accessibility = state,
        }
    }
}

/// Motif d'un refus de confidentialité (règles détaillées : `privacy`, Task 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PrivacyReason {
    DeniedApp,
    DeniedSite,
    PrivateWindow,
    /// Sites interdits configurés, mais l'adresse de la page active est
    /// illisible : rien ne prouve que le site est permis.
    UnknownSite,
    /// Page de mots de passe, d'historique ou d'extension du navigateur :
    /// toujours refusée.
    SensitivePage,
}

impl PrivacyReason {
    /// Motif affiché à l'utilisateur.
    pub fn label_fr(self) -> &'static str {
        match self {
            PrivacyReason::DeniedApp => "application interdite",
            PrivacyReason::DeniedSite => "site interdit",
            PrivacyReason::PrivateWindow => "fenêtre de navigation privée",
            PrivacyReason::UnknownSite => "site impossible à vérifier",
            PrivacyReason::SensitivePage => "page de mots de passe, d'historique ou de compte",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_contains_excludes_right_and_bottom_edges() {
        let r = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert!(r.contains(Point { x: 0.0, y: 0.0 }));
        assert!(r.contains(Point { x: 9.9, y: 9.9 }));
        assert!(!r.contains(Point { x: 10.0, y: 5.0 }));
        assert!(!r.contains(Point { x: 5.0, y: 10.0 }));
        assert!(!r.contains(Point { x: -0.1, y: 5.0 }));
    }

    #[test]
    fn rect_center_handles_negative_origin() {
        let r = Rect::new(-1920.0, -100.0, 1920.0, 1080.0);
        assert_eq!(
            r.center(),
            Point {
                x: -960.0,
                y: 440.0
            }
        );
    }

    #[test]
    fn rect_intersection() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(5.0, 5.0, 10.0, 10.0);
        assert_eq!(a.intersection(&b), Some(Rect::new(5.0, 5.0, 5.0, 5.0)));
        assert!(a.intersects(&b));
        // Bords qui se touchent : pas de surface commune.
        let c = Rect::new(10.0, 0.0, 5.0, 5.0);
        assert_eq!(a.intersection(&c), None);
        assert!(!a.intersects(&c));
        // Rectangle contenu.
        let d = Rect::new(2.0, 3.0, 1.0, 1.0);
        assert_eq!(a.intersection(&d), Some(d));
    }

    #[test]
    fn rect_new_normalizes_negative_size() {
        // Même rectangle, décrit depuis le coin opposé ; en debug comme en release.
        assert_eq!(
            Rect::new(10.0, 20.0, -4.0, -6.0),
            Rect::new(6.0, 14.0, 4.0, 6.0)
        );
        assert_eq!(
            Rect::new(0.0, 0.0, -1.0, 5.0),
            Rect::new(-1.0, 0.0, 1.0, 5.0)
        );
    }

    #[test]
    fn rect_normalized_fixes_literal() {
        let r = Rect {
            x: 10.0,
            y: 0.0,
            w: -10.0,
            h: 2.0,
        };
        assert_eq!(r.normalized(), Rect::new(0.0, 0.0, 10.0, 2.0));
    }

    #[test]
    fn rect_deserialize_normalizes_negative_size() {
        let r: Rect = serde_json::from_str(r#"{"x":10,"y":20,"w":-4,"h":-6}"#).unwrap();
        assert_eq!(r, Rect::new(6.0, 14.0, 4.0, 6.0));
        assert!(r.w >= 0.0 && r.h >= 0.0);
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"x":6.0,"y":14.0,"w":4.0,"h":6.0}"#
        );
    }

    #[test]
    fn app_info_serializes_camel_case() {
        let app = AppInfo {
            pid: 42,
            bundle_id: Some("org.exemple.app".into()),
            name: "Exemple".into(),
        };
        assert_eq!(
            serde_json::to_string(&app).unwrap(),
            r#"{"pid":42,"bundleId":"org.exemple.app","name":"Exemple"}"#
        );
    }
}
