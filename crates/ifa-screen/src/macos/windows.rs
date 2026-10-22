//! Fenêtres et application active par Core Graphics et AppKit, URL de la
//! fenêtre active par l'accessibilité. Aucune de ces fonctions n'affiche
//! d'invite : sans Enregistrement de l'écran, `CGWindowListCopyWindowInfo`
//! omet simplement les titres ; l'accessibilité n'est interrogée qu'une fois
//! `AXIsProcessTrusted()` vrai.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::Instant;

use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFIndex, CFNumber, CFRetained, CFString, CFType, CGRect,
    CFURL,
};
use objc2_core_graphics::{
    kCGNullWindowID, kCGWindowBounds, kCGWindowIsOnscreen, kCGWindowLayer, kCGWindowName,
    kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID, CGRectMakeWithDictionaryRepresentation,
    CGWindowListCopyWindowInfo, CGWindowListOption,
};

use crate::ax::fill_titles_from_ax;
use crate::macos::ax::{attribute, set_global_timeout, window_titles, with_timeout};
use crate::privacy::{
    find_web_areas, AxElement, AxUnreadable, NoWebAreaKey, WalkBudget, WebTreeRequests, WebUrl,
    WindowFingerprint, WindowSource,
};
use crate::types::{AppInfo, Rect, WindowInfo};
use crate::{Result, ScreenError};

/// Délai maximal d'une requête d'accessibilité vers une application figée,
/// réglé sur chaque élément du parcours des zones web.
const WEB_WALK_ELEMENT_TIMEOUT_S: f32 = 0.5;

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MacWindows;

type WindowDict = CFDictionary<CFString, CFType>;

fn get(dict: &WindowDict, key: &CFString) -> Option<CFRetained<CFType>> {
    dict.get(key)
}

fn number(dict: &WindowDict, key: &CFString) -> Option<i64> {
    get(dict, key)?.downcast::<CFNumber>().ok()?.as_i64()
}

fn string(dict: &WindowDict, key: &CFString) -> Option<String> {
    let s = get(dict, key)?.downcast::<CFString>().ok()?.to_string();
    (!s.is_empty()).then_some(s)
}

fn bounds(dict: &WindowDict) -> Option<Rect> {
    let raw = get(dict, unsafe { kCGWindowBounds })?
        .downcast::<CFDictionary>()
        .ok()?;
    let mut r = CGRect::default();
    // SAFETY : `raw` est le dictionnaire de bornes fourni par Core Graphics ;
    // `r` est valide.
    let ok = unsafe { CGRectMakeWithDictionaryRepresentation(Some(&raw), &mut r) };
    ok.then(|| Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height))
}

/// Identifiant et nom localisé d'un processus (`None` s'il a disparu).
fn running_app(pid: i32) -> (Option<String>, Option<String>) {
    match NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        Some(app) => (
            app.bundleIdentifier().map(|s| s.to_string()),
            app.localizedName().map(|s| s.to_string()),
        ),
        None => (None, None),
    }
}

impl WindowSource for MacWindows {
    fn windows(&self) -> Result<Vec<WindowInfo>> {
        let options =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID)
            .ok_or_else(|| ScreenError::Failed("liste des fenêtres indisponible".into()))?;
        // SAFETY : la liste contient des dictionnaires à clés CFString.
        let list: CFRetained<CFArray<WindowDict>> = unsafe { CFRetained::cast_unchecked(list) };
        let mut apps: HashMap<i32, (Option<String>, Option<String>)> = HashMap::new();
        let mut out = Vec::with_capacity(list.len());
        for dict in list.iter() {
            let (Some(id), Some(pid), Some(bounds)) = (
                number(&dict, unsafe { kCGWindowNumber }),
                number(&dict, unsafe { kCGWindowOwnerPID }),
                bounds(&dict),
            ) else {
                continue;
            };
            let pid = i32::try_from(pid).unwrap_or(-1);
            let (bundle_id, localized) = apps.entry(pid).or_insert_with(|| running_app(pid));
            let name = string(&dict, unsafe { kCGWindowOwnerName })
                .or_else(|| localized.clone())
                .unwrap_or_default();
            let on_screen = get(&dict, unsafe { kCGWindowIsOnscreen })
                .and_then(|v| v.downcast::<CFBoolean>().ok())
                .is_none_or(|b| b.as_bool());
            out.push(WindowInfo {
                id: u32::try_from(id).unwrap_or(0),
                owner: AppInfo {
                    pid,
                    bundle_id: bundle_id.clone(),
                    name,
                },
                bounds,
                layer: number(&dict, unsafe { kCGWindowLayer })
                    .and_then(|l| i32::try_from(l).ok())
                    .unwrap_or(0),
                title: string(&dict, unsafe { kCGWindowName }),
                on_screen,
            });
        }
        // Sans titre Core Graphics, celui de l'accessibilité, pour les
        // fenêtres de l'application active.
        let front = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|a| a.processIdentifier());
        if let Some(pid) = front {
            let unknown = out.iter().any(|w| {
                w.owner.pid == pid && w.title.as_deref().is_none_or(|t| t.trim().is_empty())
            });
            if unknown {
                fill_titles_from_ax(&mut out, pid, &window_titles(pid));
            }
        }
        Ok(out)
    }

    fn window_exists(&self, pid: i32, id: u32) -> Result<bool> {
        // Every window, on screen or not (minimised, hidden, other Space).
        let list = CGWindowListCopyWindowInfo(CGWindowListOption::OptionAll, kCGNullWindowID)
            .ok_or_else(|| ScreenError::Failed("liste des fenêtres indisponible".into()))?;
        // SAFETY : la liste contient des dictionnaires à clés CFString.
        let list: CFRetained<CFArray<WindowDict>> = unsafe { CFRetained::cast_unchecked(list) };
        Ok(list.iter().any(|dict| {
            number(&dict, unsafe { kCGWindowNumber }) == Some(i64::from(id))
                && number(&dict, unsafe { kCGWindowOwnerPID }) == Some(i64::from(pid))
        }))
    }

    fn activate(&self, pid: i32) -> Result<()> {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .filter(|a| !a.isTerminated())
            .ok_or_else(|| ScreenError::Failed("application fermée".into()))?;
        if app.activateWithOptions(NSApplicationActivationOptions::empty()) {
            Ok(())
        } else {
            Err(ScreenError::Failed("activation refusée".into()))
        }
    }

    fn frontmost(&self) -> Result<Option<AppInfo>> {
        let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
            return Ok(None);
        };
        Ok(Some(AppInfo {
            pid: app.processIdentifier(),
            bundle_id: app.bundleIdentifier().map(|s| s.to_string()),
            name: app
                .localizedName()
                .map(|s| s.to_string())
                .unwrap_or_default(),
        }))
    }

    fn focused_window_url(&self, pid: i32) -> WebUrl {
        // Sans Accessibilité, ne rien demander (et donc ne rien afficher).
        // SAFETY : lecture d'état sans effet.
        if !unsafe { AXIsProcessTrusted() } {
            return WebUrl::Unreadable;
        }
        set_global_timeout();
        // SAFETY : création d'une référence vers l'application `pid`.
        let app = with_timeout(
            unsafe { AXUIElement::new_application(pid) },
            WEB_WALK_ELEMENT_TIMEOUT_S,
        );
        let (bundle_id, launch) = identity(pid);
        request_web_tree(&app, pid, launch);
        let window = match attribute(&app, "AXFocusedWindow") {
            Ok(Some(v)) => v.downcast::<AXUIElement>().ok(),
            _ => None,
        };
        let url = match window {
            Some(window) => read_window(
                pid,
                launch,
                bundle_id.as_deref(),
                with_timeout(window, WEB_WALK_ELEMENT_TIMEOUT_S),
            ),
            None => WebUrl::Unreadable,
        };
        // L'utilisateur a pu changer d'application pendant la lecture : une
        // adresse qui ne serait plus celle de l'application active est écartée.
        let still_front = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .is_some_and(|a| a.processIdentifier() == pid);
        if still_front {
            url
        } else {
            WebUrl::Unreadable
        }
    }
}

/// Demandes d'arbre web et fenêtres sans zone web, pour toute la session.
static WEB_TREE_REQUESTS: Mutex<WebTreeRequests> = Mutex::new(WebTreeRequests::new());

fn requests() -> std::sync::MutexGuard<'static, WebTreeRequests> {
    WEB_TREE_REQUESTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Identifiant et date de lancement (en bits) du processus, `None` si
/// inconnus.
fn identity(pid: i32) -> (Option<String>, Option<u64>) {
    match NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        Some(app) => (
            app.bundleIdentifier().map(|s| s.to_string()),
            app.launchDate()
                .map(|d| d.timeIntervalSinceReferenceDate().to_bits()),
        ),
        None => (None, None),
    }
}

/// Chromium (Chrome, Brave, Edge, Arc…) et les vues web d'Electron ne
/// construisent leur arbre web que sur demande : `AXManualAccessibility` le
/// leur demande, sans invite (l'Accessibilité est déjà accordée). Demandé à
/// toute application active ; retenu (pid et date de lancement) seulement si
/// la demande a réussi ou si l'application ne connaît pas l'attribut. Sans
/// date de lancement, redemandé à chaque lecture. L'arbre reste construit
/// jusqu'à la fermeture de l'application.
fn request_web_tree(app: &AXUIElement, pid: i32, launch: Option<u64>) {
    if !requests().should_request(pid, launch) {
        return;
    }
    // SAFETY : attribut booléen sur l'élément application.
    let err = unsafe {
        app.set_attribute_value(
            &CFString::from_static_str("AXManualAccessibility"),
            CFBoolean::new(true),
        )
    };
    if err == AXError::Success || err == AXError::AttributeUnsupported {
        requests().record(pid, launch, Instant::now());
    }
}

/// Adresses des zones web de `window`. « Aucune zone web » est mémorisé
/// [`WebTreeRequests::NO_WEB_AREA_TTL`] par fenêtre, valable seulement si
/// l'empreinte de la fenêtre (lue avant le parcours) n'a pas changé ; jamais
/// pour un navigateur ([`NoWebAreaKey::new`]).
fn read_window(
    pid: i32,
    launch: Option<u64>,
    bundle_id: Option<&str>,
    window: CFRetained<AXUIElement>,
) -> WebUrl {
    let id = {
        let cf: &CFType = &window;
        let mut h = DefaultHasher::new();
        cf.hash(&mut h);
        h.finish()
    };
    let key = NoWebAreaKey::new(pid, launch, bundle_id, id, fingerprint(&window));
    if let Some(key) = &key {
        if requests().cached_no_web_area(key, Instant::now()) {
            return WebUrl::NoWebArea;
        }
    }
    let found = find_web_areas(Element(window), WalkBudget::DEFAULT, Instant::now);
    let url = requests().settle(pid, launch, Instant::now(), found);
    if let (WebUrl::NoWebArea, Some(key)) = (&url, key) {
        requests().cache_no_web_area(key, Instant::now());
    }
    url
}

/// Titre (`AXTitle`, vide s'il n'en a pas) et nombre d'enfants directs de
/// `window` ; `None` si l'un des deux est illisible.
fn fingerprint(window: &AXUIElement) -> Option<WindowFingerprint> {
    let title = match attribute(window, "AXTitle").ok()? {
        Some(v) => v.downcast::<CFString>().ok()?.to_string(),
        None => String::new(),
    };
    let mut count: CFIndex = 0;
    // SAFETY : `count` est un emplacement valide.
    let err = unsafe {
        window.attribute_value_count(
            &CFString::from_static_str("AXChildren"),
            NonNull::from(&mut count),
        )
    };
    let children = match err {
        AXError::Success => usize::try_from(count).ok()?,
        AXError::NoValue => 0,
        _ => return None,
    };
    Some(WindowFingerprint::new(title, children))
}

/// Élément d'accessibilité parcouru par [`find_web_areas`].
struct Element(CFRetained<AXUIElement>);

impl AxElement for Element {
    fn role(&self) -> std::result::Result<Option<String>, AxUnreadable> {
        let role = attribute(&self.0, "AXRole").map_err(|_| AxUnreadable)?;
        Ok(role
            .and_then(|v| v.downcast::<CFString>().ok())
            .map(|s| s.to_string()))
    }

    fn url(&self) -> Option<String> {
        attribute(&self.0, "AXURL")
            .ok()
            .flatten()
            .and_then(|v| match v.downcast::<CFURL>() {
                Ok(url) => Some(url.string().to_string()),
                Err(v) => v.downcast::<CFString>().ok().map(|s| s.to_string()),
            })
    }

    fn children(&self, name: &'static str) -> std::result::Result<Option<Vec<Self>>, AxUnreadable> {
        let Some(value) = attribute(&self.0, name).map_err(|_| AxUnreadable)? else {
            return Ok(None);
        };
        // Un seul élément (`AXHeader`…) : liste d'un élément.
        let value = match value.downcast::<AXUIElement>() {
            Ok(one) => {
                return Ok(Some(vec![Element(with_timeout(
                    one,
                    WEB_WALK_ELEMENT_TIMEOUT_S,
                ))]))
            }
            Err(value) => value,
        };
        // Valeur d'un autre type : attribut inutilisable, comme absent.
        let Ok(array) = value.downcast::<CFArray>() else {
            return Ok(None);
        };
        // SAFETY : les enfants d'un élément d'accessibilité sont des AXUIElement.
        let array: CFRetained<CFArray<AXUIElement>> = unsafe { CFRetained::cast_unchecked(array) };
        Ok(Some(
            array
                .iter()
                .map(|c| Element(with_timeout(c, WEB_WALK_ELEMENT_TIMEOUT_S)))
                .collect(),
        ))
    }

    fn children_range(
        &self,
        name: &'static str,
        index: usize,
        max: usize,
    ) -> std::result::Result<Option<Vec<Self>>, AxUnreadable> {
        let index = CFIndex::try_from(index).map_err(|_| AxUnreadable)?;
        let max = CFIndex::try_from(max).map_err(|_| AxUnreadable)?;
        let mut values: *const CFArray = std::ptr::null();
        // SAFETY : `values` est un emplacement valide ; la liste rendue est à nous (+1).
        let err = unsafe {
            self.0.copy_attribute_values(
                &CFString::from_static_str(name),
                index,
                max,
                NonNull::from(&mut values),
            )
        };
        match err {
            AXError::Success => {}
            AXError::NoValue | AXError::AttributeUnsupported => return Ok(None),
            _ => return Err(AxUnreadable),
        }
        let values = NonNull::new(values.cast_mut()).ok_or(AxUnreadable)?;
        // SAFETY : liste rendue par une fonction « Copy » ; les enfants d'un
        // élément d'accessibilité sont des AXUIElement.
        let array: CFRetained<CFArray<AXUIElement>> =
            unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(values)) };
        Ok(Some(
            array
                .iter()
                .map(|c| Element(with_timeout(c, WEB_WALK_ELEMENT_TIMEOUT_S)))
                .collect(),
        ))
    }

    fn count(&self, name: &'static str) -> std::result::Result<Option<usize>, AxUnreadable> {
        let mut count: CFIndex = 0;
        // SAFETY : `count` est un emplacement valide.
        let err = unsafe {
            self.0
                .attribute_value_count(&CFString::from_static_str(name), NonNull::from(&mut count))
        };
        match err {
            AXError::Success => usize::try_from(count).map(Some).map_err(|_| AxUnreadable),
            AXError::NoValue => Ok(Some(0)),
            AXError::AttributeUnsupported => Ok(None),
            _ => Err(AxUnreadable),
        }
    }
}
