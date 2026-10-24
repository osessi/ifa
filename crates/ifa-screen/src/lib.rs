//! Contrôle de la machine (étape 4) : écran, accessibilité, entrées et
//! autorisations. Le code propre à un OS vit derrière des traits ; les
//! implémentations réelles ne sont construites que par les fonctions
//! `default_*()`. Aucune fonction de lecture n'affiche d'invite.

mod ax;
mod banners;
mod calls;
mod capture;
mod clipboard;
mod diff;
mod exe;
mod geometry;
mod image;
mod input;
mod interrupt;
mod open;
mod permissions;
mod privacy;
mod recipient;
mod region;
mod risk;
mod send_to;
mod session;
mod types;
mod unsupported;

#[cfg(any(test, feature = "fakes"))]
pub mod fakes;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

pub use crate::image::{PreparedImage, RawFrame, MAX_IMAGE_BYTES};
pub use ax::{
    build_snapshot, build_snapshot_with_clock, fill_titles_from_ax, is_secure, AxAttrs, AxBudget,
    AxIndex, AxNode, AxRef, AxSnapshot, AxSource, AX_ALT_LABELS_MAX, AX_ANCESTOR_LABELS_MAX,
    AX_LABEL_MAX_CHARS, AX_MAX_JSON_BYTES, AX_TEXT_MAX_CHARS, AX_VALUE_MAX_CHARS,
};
pub use banners::{
    banner_from_texts, banner_has_code, banners_from_window, fold_text, looks_like_code,
    match_banner, Banner, BannerWatch, BannerWatchRule, BANNER_MAX_GROUP_TEXTS, BANNER_MAX_TEXTS,
    BANNER_READ_BUDGET_MS, IFA_APP_NAME,
};
pub use calls::{
    classify_call, read_banner_window, BannerControl, BannerNode, BannerPart, BannerRead,
    BannerToken, CallBanner, ControlKind, NodeKind, Press, BANNER_MAX_CONTROLS, BANNER_MAX_DEPTH,
    CALLER_MAX_CHARS, CONTROL_LABEL_MAX_CHARS,
};
pub use capture::{
    capture_for_model, front_window, CaptureRequest, CaptureTarget, MaskedCapture, ModelCapture,
    ScreenCapture,
};
pub use clipboard::{ImageClipboard, SavedClipboard, UnsupportedClipboard};
#[cfg(any(test, feature = "fakes"))]
pub use diff::thumbnail;
pub use diff::{
    frame_change, is_settled, FrameChange, Thumbnail, LOCAL_MIN_AREA_PT2, MIN_CHANGE_AREA_PT2,
    SETTLE_MAX_MS, SETTLE_POLL_MS, THUMBNAIL_H, THUMBNAIL_W,
};
pub use exe::{bundle_for_exe, exe_web_url};
pub use geometry::{fit, DisplayLayout, DisplaySource, ImageSpace, MAX_IMAGE_LONG_EDGE};
pub use input::{
    click_plan, drag_plan, parse_shortcut, scroll_plan, shortcut_plan, typing_plan, validate_event,
    EventPoster, HeldInputs, InputEvent, KeyName, KeyboardLayout, Modifiers, MouseButton, Shortcut,
    TypingPace, MAX_SCROLL_LINES, MAX_SLEEP_MS, MAX_TYPED_CHARS, MAX_TYPING_PAUSE_MS,
    MAX_UNICODE_UNITS, SYNTHETIC_TAG,
};
pub use interrupt::{
    ActivityWatch, CancelFlag, InterruptConfig, InterruptDetector, ObservedEvent, ObservedKind,
    WatchGuard,
};
pub use open::{is_catalog_start, UrlOpener, CATALOG_START_URLS, MAX_QUERY_BYTES, MAX_URL_BYTES};
pub use permissions::{PermissionProbe, PermissionRequester};
pub use privacy::{
    find_web_areas, host_matches, is_account_host, is_known_browser, privacy_verdict, AppAccess,
    AxElement, AxUnreadable, NoWebAreaKey, PrivacyRules, PrivacyVerdict, SensitiveAccess,
    SensitiveRule, WalkBudget, WebTreeRequests, WebUrl, WindowFingerprint, WindowSource,
    ALWAYS_DENIED_BUNDLES, ALWAYS_PRIVATE_BROWSER_BUNDLES, DEFAULT_PRIVATE_TITLE_MARKERS,
    KNOWN_BROWSER_BUNDLES, TABLE_FILTER_WALK_MAX,
};
pub use recipient::{
    email_address, fold_identity, grant_text, name_groups, recipient_identity, recipient_key,
    IDENTITY_MAX_CHARS,
};
pub use region::{check_png, crop_region, model_image, ZonePng, ZoneShot, ZONE_MAX_SIDE};
pub use risk::{
    classify_action, classify_drag, raise, ActionRisk, RiskReason, ScreenAction, Target,
    ADDRESS_BAR_LABELS, CONSEQUENTIAL_WORDS, DROP_WORDS, FINANCIAL_WORDS, HARMLESS_CMD_SHORTCUTS,
    MAX_WAIT_MS,
};
pub use send_to::{Recipient, RecipientField, SendRecipients};
pub use session::{
    ActOutcome, Classification, Observation, ObserveRequest, Protected, ScreenBackends,
    ScreenControl, ScreenSession, SendContext, SessionClock, SystemClock,
};
pub use types::{
    AppInfo, DisplayInfo, Permission, PermissionState, PermissionStatus, Point, PrivacyReason,
    Rect, WindowInfo,
};
pub use unsupported::{
    UnsupportedActivityWatch, UnsupportedAx, UnsupportedBannerWatch, UnsupportedCapture,
    UnsupportedDisplays, UnsupportedOpener, UnsupportedPermissions, UnsupportedPoster,
    UnsupportedRequester, UnsupportedWindows,
};

/// Erreurs du contrôle de la machine. Messages rédigés par le cœur, en
/// français ; ils ne contiennent jamais de secret.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ScreenError {
    #[error("le contrôle de la machine n'est pas encore disponible sur ce système")]
    Unsupported,
    #[error("autorisation manquante : {}", .0.label_fr())]
    PermissionMissing(Permission),
    #[error("refusé pour la confidentialité : {}", .0.label_fr())]
    PrivacyRefused(PrivacyReason),
    #[error("l'écran a changé depuis la dernière observation")]
    StaleSnapshot,
    #[error("élément inconnu : {0}")]
    UnknownElement(u32),
    #[error("champ secret : Ifa ne le lit ni ne le remplit à la place de l'utilisateur")]
    SecureField,
    #[error("action refusée : la cible est une fenêtre d'Ifa")]
    IfaWindowTarget,
    #[error("focus clavier inconnu : Ifa ne tape pas sans savoir où")]
    FocusUnknown,
    #[error("position hors de l'écran")]
    OutOfBounds,
    #[error("interrompu par l'utilisateur")]
    Interrupted,
    #[error("délai dépassé")]
    Timeout,
    #[error("entrée invalide : {0}")]
    InvalidInput(String),
    #[error("échec : {0}")]
    Failed(String),
}

pub type Result<T> = std::result::Result<T, ScreenError>;

/// Lecteur d'état des autorisations du système courant (sans invite).
pub fn default_permissions() -> Box<dyn PermissionProbe> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::permissions::MacPermissions)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedPermissions)
    }
}

/// Requêtes d'autorisation du système courant. Affiche des invites : à
/// n'appeler qu'en réponse à un clic de l'utilisateur.
pub fn default_requester() -> Box<dyn PermissionRequester> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::request::MacRequester::new())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedRequester)
    }
}

/// Configuration des écrans du système courant (aucune autorisation requise).
pub fn default_displays() -> Box<dyn DisplaySource> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::displays::MacDisplays)
    }
    #[cfg(windows)]
    {
        Box::new(windows::displays::WinDisplays)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Box::new(UnsupportedDisplays)
    }
}

/// Fenêtres et application active du système courant. Sans invite : sans
/// Enregistrement de l'écran les titres sont inconnus, sans Accessibilité
/// l'URL de la fenêtre active l'est aussi.
pub fn default_windows() -> Box<dyn WindowSource> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::windows::MacWindows)
    }
    #[cfg(windows)]
    {
        Box::new(windows::window_list::WinWindows)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Box::new(UnsupportedWindows)
    }
}

/// Accessibilité du système courant (arbre de la fenêtre active, élément
/// sous un point, pression, focus). Sans invite : sans Accessibilité
/// accordée, chaque appel échoue par `PermissionMissing` sans rien
/// demander au système.
pub fn default_ax() -> Box<dyn AxSource> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::ax::MacAx::new())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedAx)
    }
}

/// Capture d'écran du système courant pour le modèle : ScreenCaptureKit
/// (macOS 14+), repli Core Graphics sinon ou en cas d'échec. Confidentialité
/// toujours appliquée ([`capture_for_model`]) ; la capture brute n'est pas
/// accessible. Sans Enregistrement de l'écran, `PermissionMissing` sans rien
/// appeler (donc sans invite).
pub fn default_model_capture() -> ModelCapture {
    #[cfg(target_os = "macos")]
    {
        ModelCapture::new(Box::new(macos::capture_sck::MacCapture))
    }
    #[cfg(windows)]
    {
        ModelCapture::new(Box::new(windows::capture_gdi::WinCaptureGdi))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        ModelCapture::new(Box::new(UnsupportedCapture))
    }
}

/// Comme [`default_model_capture`], par le seul repli Core Graphics
/// (diagnostic du propriétaire).
pub fn default_model_capture_fallback() -> ModelCapture {
    #[cfg(target_os = "macos")]
    {
        ModelCapture::new(Box::new(macos::capture_cg::MacCaptureCg))
    }
    #[cfg(not(target_os = "macos"))]
    {
        ModelCapture::new(Box::new(UnsupportedCapture))
    }
}

/// Envoi des événements souris et clavier au système courant, chacun marqué
/// [`SYNTHETIC_TAG`]. Sans Accessibilité, `PermissionMissing` sans rien
/// envoyer (donc sans invite).
pub fn default_event_poster() -> Box<dyn EventPoster> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::events::MacPoster::new())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedPoster)
    }
}

/// Écoute de la souris réelle du système courant, pour l'interruption par
/// l'utilisateur (aucun événement clavier écouté). N'écoute qu'entre
/// `start` et la destruction du garde ; sans Accessibilité,
/// `PermissionMissing` sans rien créer (donc sans invite).
pub fn default_activity_watch() -> Box<dyn ActivityWatch> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::tap::MacTapWatch)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedActivityWatch)
    }
}

/// Disposition du clavier active, lue maintenant (à rappeler à chaque
/// session : l'utilisateur peut en changer). Aucune autorisation requise.
/// Sur macOS, la lecture passe par le fil principal (boucle d'événements de
/// l'application) : `Failed` s'il ne répond pas en 2 s.
pub fn default_keyboard_layout() -> Result<Box<dyn KeyboardLayout>> {
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(macos::layout::MacLayout::current()?))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(ScreenError::Unsupported)
    }
}

/// Opens an https address in the owner's default browser (through `NSWorkspace`). No
/// permission needed, so no prompt.
pub fn default_url_opener() -> Box<dyn UrlOpener> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::open::MacOpener)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(UnsupportedOpener)
    }
}

/// Observer of the notification banners (Notification Center through Accessibility on macOS,
/// notification toasts through UI Automation on Windows). Nothing runs before `start`; on macOS,
/// without Accessibility already granted, `start` fails with `PermissionMissing` and creates
/// nothing (no prompt).
pub fn default_banner_watch() -> Box<dyn BannerWatch> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::banners::MacBannerWatch::default())
    }
    #[cfg(windows)]
    {
        Box::new(windows::toasts::ToastWatch::default())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Box::new(UnsupportedBannerWatch)
    }
}

/// The system's image clipboard (no permission needed to write; the paste keys need
/// Accessibility on macOS, refused without it, never a prompt).
pub fn default_image_clipboard() -> Box<dyn ImageClipboard> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::clipboard::MacImageClipboard)
    }
    #[cfg(windows)]
    {
        Box::new(windows::clipboard::WinImageClipboard)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Box::new(UnsupportedClipboard)
    }
}

/// Tout le contrôle de la machine du système courant, pour une session
/// ([`ScreenSession::start`]) : à rappeler pour chaque session. La
/// disposition du clavier n'est lue qu'au premier raccourci (lecture sur le
/// fil principal sur macOS). Rien ne tourne avant `start` ; aucune de ces
/// parties n'affiche d'invite. Hors macOS : implémentations `Unsupported`.
pub fn default_screen() -> ScreenBackends {
    use std::sync::Arc;
    #[cfg(target_os = "macos")]
    {
        ScreenBackends {
            permissions: Arc::new(macos::permissions::MacPermissions),
            displays: Arc::new(macos::displays::MacDisplays),
            windows: Arc::new(macos::windows::MacWindows),
            capture: Arc::new(ModelCapture::new(Box::new(macos::capture_sck::MacCapture))),
            ax: Arc::new(macos::ax::MacAx::new()),
            poster: Arc::new(macos::events::MacPoster::new()),
            layout: Arc::new(session::LazyLayout::new(|| {
                Ok(Box::new(macos::layout::MacLayout::current()?) as Box<dyn KeyboardLayout>)
            })),
            watch: Arc::new(macos::tap::MacTapWatch),
            opener: Arc::new(macos::open::MacOpener),
            clock: Arc::new(SystemClock::new()),
        }
    }
    #[cfg(windows)]
    {
        // Zone capture only: without a permission probe, screen sessions stay refused.
        ScreenBackends {
            permissions: Arc::new(UnsupportedPermissions),
            displays: Arc::new(windows::displays::WinDisplays),
            windows: Arc::new(windows::window_list::WinWindows),
            capture: Arc::new(ModelCapture::new(Box::new(
                windows::capture_gdi::WinCaptureGdi,
            ))),
            ax: Arc::new(UnsupportedAx),
            poster: Arc::new(UnsupportedPoster),
            layout: Arc::new(session::LazyLayout::new(|| Err(ScreenError::Unsupported))),
            watch: Arc::new(UnsupportedActivityWatch),
            opener: Arc::new(UnsupportedOpener),
            clock: Arc::new(SystemClock::new()),
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        ScreenBackends {
            permissions: Arc::new(UnsupportedPermissions),
            displays: Arc::new(UnsupportedDisplays),
            windows: Arc::new(UnsupportedWindows),
            capture: Arc::new(ModelCapture::new(Box::new(UnsupportedCapture))),
            ax: Arc::new(UnsupportedAx),
            poster: Arc::new(UnsupportedPoster),
            layout: Arc::new(session::LazyLayout::new(|| Err(ScreenError::Unsupported))),
            watch: Arc::new(UnsupportedActivityWatch),
            opener: Arc::new(UnsupportedOpener),
            clock: Arc::new(SystemClock::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_missing_names_the_permission() {
        assert_eq!(
            ScreenError::PermissionMissing(Permission::ScreenRecording).to_string(),
            "autorisation manquante : Enregistrement de l'écran"
        );
    }

    #[test]
    fn privacy_refused_is_french() {
        assert_eq!(
            ScreenError::PrivacyRefused(PrivacyReason::DeniedApp).to_string(),
            "refusé pour la confidentialité : application interdite"
        );
    }
}
