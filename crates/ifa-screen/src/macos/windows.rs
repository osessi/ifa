//! Fenêtres et application active par Core Graphics et AppKit, URL de la
//! fenêtre active par l'accessibilité. Aucune de ces fonctions n'affiche
//! d'invite : sans Enregistrement de l'écran, `CGWindowListCopyWindowInfo`
//! omet simplement les titres ; l'accessibilité n'est interrogée qu'une fois
//! `AXIsProcessTrusted()` vrai.

use std::collections::{HashMap, VecDeque};
use std::ptr::{self, NonNull};
use std::sync::Mutex;

use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect, CFURL,
};
use objc2_core_graphics::{
    kCGNullWindowID, kCGWindowBounds, kCGWindowIsOnscreen, kCGWindowLayer, kCGWindowName,
    kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID, CGRectMakeWithDictionaryRepresentation,
    CGWindowListCopyWindowInfo, CGWindowListOption,
};

use crate::privacy::{WebTreeRequests, WebUrl, WindowSource};
use crate::types::{AppInfo, Rect, WindowInfo};
use crate::{Result, ScreenError};

/// Délai maximal d'une requête d'accessibilité vers une application figée.
const AX_TIMEOUT_S: f32 = 0.5;
/// Éléments parcourus au plus pour trouver la zone web.
const AX_MAX_NODES: usize = 400;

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
        Ok(out)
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
        // SAFETY : création d'une référence vers l'application `pid`.
        let app = unsafe { AXUIElement::new_application(pid) };
        // SAFETY : réglage local à cette référence.
        unsafe { app.set_messaging_timeout(AX_TIMEOUT_S) };
        let first = request_web_tree_once(&app, pid);
        let window = match attribute(&app, "AXFocusedWindow") {
            Ok(Some(v)) => v.downcast::<AXUIElement>().ok(),
            _ => None,
        };
        let url = match window {
            Some(window) => WebTreeRequests::settle(first, web_area_url(window)),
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

/// Processus à qui l'arbre web a déjà été demandé.
static WEB_TREE_REQUESTS: Mutex<WebTreeRequests> = Mutex::new(WebTreeRequests::new());

/// Chromium (Chrome, Brave, Edge, Arc…) et les vues web d'Electron ne
/// construisent leur arbre web que sur demande : `AXManualAccessibility` le
/// leur demande, sans invite (l'Accessibilité est déjà accordée). Demandé à
/// toute application active, une fois par processus (pid et date de
/// lancement) ; l'arbre reste construit jusqu'à la fermeture de
/// l'application. Vrai si la demande vient d'être faite.
fn request_web_tree_once(app: &AXUIElement, pid: i32) -> bool {
    let launch = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .and_then(|a| a.launchDate())
        .map_or(0, |d| d.timeIntervalSinceReferenceDate().to_bits());
    let first = WEB_TREE_REQUESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .first_request(pid, launch);
    if !first {
        return false;
    }
    // SAFETY : attribut booléen sur l'élément application.
    unsafe {
        app.set_attribute_value(
            &CFString::from_static_str("AXManualAccessibility"),
            CFBoolean::new(true),
        )
    };
    true
}

/// Valeur d'un attribut d'accessibilité : `Ok(None)` si l'élément n'en a
/// pas, `Err` si la lecture échoue (délai, élément disparu…).
fn attribute(
    el: &AXUIElement,
    name: &'static str,
) -> std::result::Result<Option<CFRetained<CFType>>, AXError> {
    let name = CFString::from_static_str(name);
    let mut value: *const CFType = ptr::null();
    // SAFETY : `value` est un emplacement valide ; la valeur rendue est à nous (+1).
    let err = unsafe { el.copy_attribute_value(&name, NonNull::from(&mut value)) };
    match err {
        // SAFETY : valeur rendue par une fonction « Copy ».
        AXError::Success => {
            Ok(NonNull::new(value.cast_mut()).map(|v| unsafe { CFRetained::from_raw(v) }))
        }
        AXError::NoValue | AXError::AttributeUnsupported => Ok(None),
        other => Err(other),
    }
}

/// Adresse de la première zone web (`AXWebArea`) sous `window`, en largeur.
/// `NoWebArea` seulement si tout l'arbre a été lu sans erreur.
fn web_area_url(window: CFRetained<AXUIElement>) -> WebUrl {
    let mut queue = VecDeque::from([window]);
    let mut visited = 0;
    while let Some(el) = queue.pop_front() {
        visited += 1;
        if visited > AX_MAX_NODES {
            return WebUrl::Unreadable;
        }
        let Ok(role) = attribute(&el, "AXRole") else {
            return WebUrl::Unreadable;
        };
        let role = role
            .and_then(|v| v.downcast::<CFString>().ok())
            .map(|s| s.to_string());
        if role.as_deref() == Some("AXWebArea") {
            let url =
                attribute(&el, "AXURL")
                    .ok()
                    .flatten()
                    .and_then(|v| match v.downcast::<CFURL>() {
                        Ok(url) => Some(url.string().to_string()),
                        Err(v) => v.downcast::<CFString>().ok().map(|s| s.to_string()),
                    });
            return url.map_or(WebUrl::Unreadable, WebUrl::Url);
        }
        let children = match attribute(&el, "AXChildren") {
            Ok(Some(v)) => v.downcast::<CFArray>().ok(),
            Ok(None) => None,
            Err(_) => return WebUrl::Unreadable,
        };
        let Some(children) = children else {
            continue;
        };
        // SAFETY : les enfants d'un élément d'accessibilité sont des AXUIElement.
        let children: CFRetained<CFArray<AXUIElement>> =
            unsafe { CFRetained::cast_unchecked(children) };
        queue.extend(children.iter());
    }
    WebUrl::NoWebArea
}
