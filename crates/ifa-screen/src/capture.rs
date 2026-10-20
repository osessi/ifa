//! Capture à la demande pour le modèle. Le trait [`ScreenCapture`] cache
//! l'OS ; [`capture_for_model`] l'encadre de la confidentialité : verdict
//! avant, nouvelle vérification juste après, masques appliqués avant que
//! l'image ne sorte de la crate. Logique pure, testée par `tests/capture.rs`.

use crate::image::{prepare_image, PreparedImage, RawFrame};
use crate::privacy::{privacy_verdict, PrivacyRules, PrivacyVerdict, WindowSource};
use crate::types::{AppInfo, PrivacyReason, Rect, WindowInfo};
use crate::{Result, ScreenError};

/// Ce qu'il faut capturer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    /// Écran entier (identifiant Core Graphics).
    Display(u32),
    /// Une fenêtre (identifiant Core Graphics).
    Window(u32),
    /// Fenêtre active : première fenêtre de niveau 0 de l'application active.
    FrontWindow,
}

/// Demande de capture. `exclude_pids` : processus à retirer de l'image quand
/// le système le permet (ScreenCaptureKit) ; sinon les masques les couvrent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    pub target: CaptureTarget,
    pub exclude_pids: Vec<i32>,
}

/// Capture d'écran à la demande. Rien ne tourne entre deux appels.
pub trait ScreenCapture: Send + Sync {
    fn capture(&self, req: &CaptureRequest) -> Result<RawFrame>;
}

/// Image prête pour le modèle et application active au moment de la capture.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskedCapture {
    pub image: PreparedImage,
    pub app: AppInfo,
    /// Vrai si une zone au moins a été noircie.
    pub masked: bool,
}

/// Fenêtre active : première fenêtre de niveau 0 de `front` (même règle que
/// [`privacy_verdict`]).
pub fn front_window<'a>(windows: &'a [WindowInfo], front: &AppInfo) -> Option<&'a WindowInfo> {
    windows
        .iter()
        .find(|w| w.owner.pid == front.pid && w.layer == 0)
}

/// Région assez grande pour contenir tous les écrans : le verdict pris avant
/// la capture ne sert qu'au refus et aux processus exclus.
const EVERYWHERE: Rect = Rect {
    x: -1.0e9,
    y: -1.0e9,
    w: 2.0e9,
    h: 2.0e9,
};

/// État des fenêtres à un instant.
struct Scene {
    windows: Vec<WindowInfo>,
    front: Option<AppInfo>,
    url: Option<String>,
}

impl Scene {
    fn read(source: &dyn WindowSource) -> Result<Self> {
        let windows = source.windows()?;
        let front = source.frontmost()?;
        let url = front
            .as_ref()
            .and_then(|a| source.focused_window_url(a.pid));
        Ok(Self {
            windows,
            front,
            url,
        })
    }

    fn verdict(&self, rules: &PrivacyRules, region: Rect) -> PrivacyVerdict {
        privacy_verdict(
            &self.windows,
            self.front.as_ref(),
            self.url.as_deref(),
            rules,
            region,
        )
    }
}

/// Capture `target` pour le modèle :
///
/// 1. verdict de confidentialité : refus → `PrivacyRefused`, sans capture ;
/// 2. capture, les processus interdits et Ifa exclus ([`CaptureTarget::FrontWindow`]
///    est d'abord résolue en fenêtre précise) ;
/// 3. juste après : application active relue (autre pid → `StaleSnapshot`) et
///    verdict recalculé (refus → `PrivacyRefused` ; autre verdict →
///    `StaleSnapshot`) ; l'image est alors jetée ;
/// 4. [`prepare_image`] avec les masques du verdict (image entièrement
///    masquée → refusée).
pub fn capture_for_model(
    capture: &dyn ScreenCapture,
    windows: &dyn WindowSource,
    rules: &PrivacyRules,
    target: CaptureTarget,
    max_long_edge: u32,
    layout_fingerprint: u64,
) -> Result<MaskedCapture> {
    let before = Scene::read(windows)?;
    let exclude_pids = match before.verdict(rules, EVERYWHERE) {
        PrivacyVerdict::Allow { exclude_pids, .. } => exclude_pids,
        PrivacyVerdict::Refuse(reason) => return Err(ScreenError::PrivacyRefused(reason)),
    };
    let Some(app) = before.front.clone() else {
        // Le verdict refuse déjà une application active inconnue.
        return Err(ScreenError::PrivacyRefused(PrivacyReason::DeniedApp));
    };
    let target = match target {
        CaptureTarget::FrontWindow => CaptureTarget::Window(
            front_window(&before.windows, &app)
                .ok_or_else(|| ScreenError::Failed("aucune fenêtre active".to_string()))?
                .id,
        ),
        other => other,
    };

    let frame = capture.capture(&CaptureRequest {
        target,
        exclude_pids,
    })?;

    let after = Scene::read(windows)?;
    if after.front.as_ref().map(|a| a.pid) != Some(app.pid) {
        return Err(ScreenError::StaleSnapshot);
    }
    let region = frame.region();
    let verdict = after.verdict(rules, region);
    let mask = match verdict {
        PrivacyVerdict::Refuse(reason) => return Err(ScreenError::PrivacyRefused(reason)),
        PrivacyVerdict::Allow { ref mask, .. } => mask.clone(),
    };
    if before.verdict(rules, region) != verdict {
        return Err(ScreenError::StaleSnapshot);
    }

    let image = prepare_image(&frame, &mask, max_long_edge, layout_fingerprint)?;
    Ok(MaskedCapture {
        image,
        app,
        masked: !mask.is_empty(),
    })
}
