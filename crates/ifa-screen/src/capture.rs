//! Capture à la demande pour le modèle. Le trait [`ScreenCapture`] cache
//! l'OS ; [`capture_for_model`] l'encadre de la confidentialité : verdict
//! avant, nouvelle vérification juste après, masques appliqués avant que
//! l'image ne sorte de la crate. Logique pure, testée par `tests/capture.rs`.

use crate::diff::{masked_thumbnail, Thumbnail};
use crate::image::{prepare_image, PreparedImage, RawFrame};
use crate::privacy::{privacy_verdict, PrivacyRules, PrivacyVerdict, WebUrl, WindowSource};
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
    /// Miniature de la même image, masques appliqués : comparaison avant et
    /// après une action ([`crate::frame_change`]).
    pub thumbnail: Thumbnail,
}

/// Capture d'écran du système pour le modèle : la seule voie publique vers
/// une capture réelle. Elle ne rend que des images passées par
/// [`capture_for_model`] (verdict, nouvelle vérification, masques) ; la
/// capture brute qu'elle enveloppe n'est pas accessible.
///
/// Construite par `default_model_capture()` (ou
/// `default_model_capture_fallback()` pour le diagnostic du propriétaire).
///
/// Elle n'est pas une [`ScreenCapture`] : impossible d'en tirer une image brute.
///
/// ```compile_fail,E0277
/// fn raw<C: ifa_screen::ScreenCapture>(_: &C) {}
/// raw(&ifa_screen::default_model_capture());
/// ```
///
/// La capture enveloppée est privée :
///
/// ```compile_fail,E0616
/// let backend = &ifa_screen::default_model_capture().backend;
/// ```
///
/// Aucune fabrique publique ne rend la capture brute :
///
/// ```compile_fail,E0425
/// let raw = ifa_screen::default_capture();
/// ```
///
/// ```compile_fail,E0432
/// use ifa_screen::prepare_image;
/// ```
pub struct ModelCapture {
    backend: Box<dyn ScreenCapture>,
}

impl ModelCapture {
    pub(crate) fn new(backend: Box<dyn ScreenCapture>) -> Self {
        Self { backend }
    }

    /// Capture `target` par [`capture_for_model`].
    pub fn capture(
        &self,
        windows: &dyn WindowSource,
        rules: &PrivacyRules,
        target: CaptureTarget,
        max_long_edge: u32,
        layout_fingerprint: u64,
    ) -> Result<MaskedCapture> {
        capture_for_model(
            self.backend.as_ref(),
            windows,
            rules,
            target,
            max_long_edge,
            layout_fingerprint,
        )
    }

    /// Comme [`ModelCapture::capture`], avec la fenêtre effectivement
    /// capturée et l'état des fenêtres relu juste après la capture (pour la
    /// session).
    pub(crate) fn capture_with_scene(
        &self,
        windows: &dyn WindowSource,
        rules: &PrivacyRules,
        target: CaptureTarget,
        max_long_edge: u32,
        layout_fingerprint: u64,
        extra_mask: &mut dyn FnMut(&Scene, Rect) -> Result<Vec<Rect>>,
    ) -> Result<(MaskedCapture, CaptureTarget, Scene)> {
        let mut checked = capture_checked(self.backend.as_ref(), windows, rules, target)?;
        let region = checked.frame.region();
        let extra = extra_mask(&checked.scene, region)?;
        checked
            .mask
            .extend(extra.iter().filter_map(|r| r.intersection(&region)));
        let image = prepare_image(
            &checked.frame,
            &checked.mask,
            max_long_edge,
            layout_fingerprint,
        )?;
        let out = MaskedCapture {
            image,
            thumbnail: masked_thumbnail(&checked.frame, &checked.mask),
            masked: !checked.mask.is_empty(),
            app: checked.app,
        };
        Ok((out, checked.target, checked.scene))
    }

    /// Display `display` for a zone capture: the same checks as [`capture_for_model`] (verdict,
    /// capture with Ifa and denied apps excluded, fresh verdict right after), then the masks
    /// painted black at full resolution. Front app refused: `PrivacyRefused`, nothing captured.
    pub fn capture_zone(
        &self,
        windows: &dyn WindowSource,
        rules: &PrivacyRules,
        display: u32,
    ) -> Result<crate::region::ZoneShot> {
        let checked = capture_checked(
            self.backend.as_ref(),
            windows,
            rules,
            CaptureTarget::Display(display),
        )?;
        let PrivacyVerdict::Allow {
            source, local_only, ..
        } = checked.scene.verdict(rules, checked.frame.region())
        else {
            return Err(ScreenError::StaleSnapshot);
        };
        let masked = !checked.mask.is_empty();
        let frame = crate::region::paint_masks(checked.frame, &checked.mask)?;
        Ok(crate::region::ZoneShot::new(
            frame,
            checked.app,
            source,
            local_only,
            masked,
        ))
    }

    /// Miniature masquée seule (sans JPEG), mêmes vérifications que
    /// [`capture_for_model`] : attente d'un écran stable après une action.
    pub(crate) fn thumbnail(
        &self,
        windows: &dyn WindowSource,
        rules: &PrivacyRules,
        target: CaptureTarget,
    ) -> Result<(Thumbnail, AppInfo)> {
        let checked = capture_checked(self.backend.as_ref(), windows, rules, target)?;
        Ok((masked_thumbnail(&checked.frame, &checked.mask), checked.app))
    }
}

impl std::fmt::Debug for ModelCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelCapture").finish_non_exhaustive()
    }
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
pub(crate) const EVERYWHERE: Rect = Rect {
    x: -1.0e9,
    y: -1.0e9,
    w: 2.0e9,
    h: 2.0e9,
};

/// État des fenêtres à un instant.
#[derive(Debug, Clone)]
pub(crate) struct Scene {
    pub(crate) windows: Vec<WindowInfo>,
    pub(crate) front: Option<AppInfo>,
    pub(crate) url: WebUrl,
}

impl Scene {
    pub(crate) fn read(source: &dyn WindowSource) -> Result<Self> {
        let windows = source.windows()?;
        let front = source.frontmost()?;
        let url = front
            .as_ref()
            .map_or(WebUrl::Unreadable, |a| source.focused_window_url(a.pid));
        Ok(Self {
            windows,
            front,
            url,
        })
    }

    pub(crate) fn verdict(&self, rules: &PrivacyRules, region: Rect) -> PrivacyVerdict {
        privacy_verdict(&self.windows, self.front.as_ref(), &self.url, rules, region)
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
///    masquée → refusée), et la miniature avec les mêmes masques.
pub fn capture_for_model(
    capture: &dyn ScreenCapture,
    windows: &dyn WindowSource,
    rules: &PrivacyRules,
    target: CaptureTarget,
    max_long_edge: u32,
    layout_fingerprint: u64,
) -> Result<MaskedCapture> {
    let checked = capture_checked(capture, windows, rules, target)?;
    let image = prepare_image(
        &checked.frame,
        &checked.mask,
        max_long_edge,
        layout_fingerprint,
    )?;
    Ok(MaskedCapture {
        image,
        thumbnail: masked_thumbnail(&checked.frame, &checked.mask),
        masked: !checked.mask.is_empty(),
        app: checked.app,
    })
}

/// Capture vérifiée, avant préparation : jamais hors de la crate.
struct Checked {
    frame: RawFrame,
    mask: Vec<Rect>,
    app: AppInfo,
    /// Cible effectivement capturée (`FrontWindow` résolue).
    target: CaptureTarget,
    /// État des fenêtres relu juste après la capture.
    scene: Scene,
}

/// Étapes 1 à 3 de [`capture_for_model`].
fn capture_checked(
    capture: &dyn ScreenCapture,
    windows: &dyn WindowSource,
    rules: &PrivacyRules,
    target: CaptureTarget,
) -> Result<Checked> {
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
    Ok(Checked {
        frame,
        mask,
        app,
        target,
        scene: after,
    })
}
