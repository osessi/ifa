//! Types partagés : géométrie, applications, autorisations.

use serde::{Deserialize, Serialize};

/// Point en points globaux Core Graphics (origine en haut à gauche de l'écran
/// principal, y vers le bas).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// Rectangle en points globaux Core Graphics. `w` et `h` sont positifs ou nuls.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    /// Les dimensions doivent être positives ou nulles (vérifié en debug).
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        debug_assert!(
            w >= 0.0 && h >= 0.0,
            "Rect : dimensions négatives ({w} × {h})"
        );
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

/// Application en cours d'exécution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub pid: i32,
    pub bundle_id: Option<String>,
    pub name: String,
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
}

impl PrivacyReason {
    /// Motif affiché à l'utilisateur.
    pub fn label_fr(self) -> &'static str {
        match self {
            PrivacyReason::DeniedApp => "application interdite",
            PrivacyReason::DeniedSite => "site interdit",
            PrivacyReason::PrivateWindow => "fenêtre de navigation privée",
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
    #[should_panic(expected = "dimensions négatives")]
    #[cfg(debug_assertions)]
    fn rect_new_rejects_negative_size() {
        let _ = Rect::new(0.0, 0.0, -1.0, 5.0);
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
