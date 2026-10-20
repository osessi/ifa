//! Accessibilité par `AXUIElement` : lecture de l'arbre, élément sous un
//! point, pression, focus. Aucune fonction n'affiche d'invite : rien n'est
//! demandé au système tant que `AXIsProcessTrusted()` est faux. La valeur
//! (`AXValue`) d'un champ secret n'est jamais lue, même demandée.

use std::collections::{HashMap, HashSet};
use std::ptr::{self, NonNull};
use std::sync::{Mutex, Once};

use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXIsProcessTrusted, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize, CFURL,
};

use crate::ax::{is_secure, AxAttrs, AxRef, AxSource};
use crate::types::{Permission, Point, Rect};
use crate::{Result, ScreenError};

/// Délai maximal d'une requête vers une application figée, pour chaque
/// élément lu par [`MacAx`].
const AX_TIMEOUT_S: f32 = 0.25;

/// Délai par défaut de tout élément du processus (réglé une fois sur
/// l'élément système), pour qu'aucune lecture ne prenne les 6 s du système.
const AX_GLOBAL_TIMEOUT_S: f32 = 0.5;

/// Règle une fois le délai par défaut de toutes les requêtes
/// d'accessibilité du processus. Sans effet visible, sans invite.
pub(crate) fn set_global_timeout() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY : réglage du délai global sur l'élément système.
        unsafe {
            let system = AXUIElement::new_system_wide();
            system.set_messaging_timeout(AX_GLOBAL_TIMEOUT_S);
        }
    });
}

/// Règle le délai de `el` (local à cette référence).
pub(crate) fn with_timeout(el: CFRetained<AXUIElement>, seconds: f32) -> CFRetained<AXUIElement> {
    // SAFETY : réglage local à cette référence.
    unsafe { el.set_messaging_timeout(seconds) };
    el
}

/// Valeur d'un attribut d'accessibilité : `Ok(None)` si l'élément n'en a
/// pas, `Err` si la lecture échoue (délai, élément disparu…).
pub(crate) fn attribute(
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

/// Lecture impossible : élément disparu, délai dépassé…
fn failed(err: AXError) -> ScreenError {
    match err {
        AXError::CannotComplete => ScreenError::Timeout,
        AXError::APIDisabled => ScreenError::PermissionMissing(Permission::Accessibility),
        other => ScreenError::Failed(format!("accessibilité : erreur {}", other.0)),
    }
}

fn trusted() -> Result<()> {
    // SAFETY : lecture d'état sans effet ni invite.
    if unsafe { AXIsProcessTrusted() } {
        set_global_timeout();
        Ok(())
    } else {
        Err(ScreenError::PermissionMissing(Permission::Accessibility))
    }
}

/// Éléments retenus par [`MacAx`], désignés par une poignée.
struct Handles {
    next: u64,
    by_ref: HashMap<u64, CFRetained<AXUIElement>>,
}

// SAFETY : un `AXUIElement` est un objet Core Foundation immuable (une
// référence vers un élément d'une autre application) ; le retenir, le
// libérer et l'interroger sont permis depuis n'importe quel fil. L'accès
// à la table passe par un `Mutex`.
unsafe impl Send for Handles {}

/// Accessibilité macOS. Les poignées rendues restent valables jusqu'au
/// prochain [`AxSource::release_except`] qui ne les garde pas.
pub(crate) struct MacAx {
    handles: Mutex<Handles>,
}

impl MacAx {
    pub(crate) fn new() -> Self {
        Self {
            handles: Mutex::new(Handles {
                next: 1,
                by_ref: HashMap::new(),
            }),
        }
    }

    fn handles(&self) -> std::sync::MutexGuard<'_, Handles> {
        self.handles.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn register(&self, el: CFRetained<AXUIElement>) -> AxRef {
        let el = with_timeout(el, AX_TIMEOUT_S);
        let mut h = self.handles();
        let r = h.next;
        h.next += 1;
        h.by_ref.insert(r, el);
        AxRef(r)
    }

    fn get(&self, e: AxRef) -> Result<CFRetained<AXUIElement>> {
        self.handles()
            .by_ref
            .get(&e.0)
            .cloned()
            .ok_or_else(|| ScreenError::Failed("élément d'accessibilité oublié".into()))
    }

    fn element_attribute(&self, el: &AXUIElement, name: &'static str) -> Result<Option<AxRef>> {
        match attribute(el, name).map_err(failed)? {
            Some(v) => Ok(v.downcast::<AXUIElement>().ok().map(|e| self.register(e))),
            None => Ok(None),
        }
    }
}

/// Attributs lus d'un seul appel, dans cet ordre (jamais `AXValue`).
const ATTRIBUTES: [&str; 10] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXPlaceholderValue",
    "AXPosition",
    "AXSize",
    "AXEnabled",
    "AXFocused",
    "AXURL",
];

/// Valeurs des [`ATTRIBUTES`] de `el` ; `None` pour un attribut absent ou
/// en erreur.
fn read_attributes(el: &AXUIElement) -> Result<Vec<Option<CFRetained<CFType>>>> {
    let names: Vec<CFRetained<CFString>> = ATTRIBUTES
        .iter()
        .map(|n| CFString::from_static_str(n))
        .collect();
    let names = CFArray::from_retained_objects(&names);
    let mut values: *const CFArray = ptr::null();
    // SAFETY : `names` contient des CFString ; `values` est un emplacement
    // valide, la liste rendue est à nous (+1).
    let err = unsafe {
        el.copy_multiple_attribute_values(
            names.as_opaque(),
            AXCopyMultipleAttributeOptions::empty(),
            NonNull::from(&mut values),
        )
    };
    if err != AXError::Success {
        return Err(failed(err));
    }
    let values = NonNull::new(values.cast_mut())
        .ok_or_else(|| ScreenError::Failed("accessibilité : aucune valeur".into()))?;
    // SAFETY : liste rendue par une fonction « Copy », d'objets CF.
    let values: CFRetained<CFArray<CFType>> =
        unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(values)) };
    Ok((0..ATTRIBUTES.len())
        .map(|i| values.get(i).filter(|v| !is_error_value(v)))
        .collect())
}

/// Emplacement d'erreur d'une lecture groupée (`kAXValueAXErrorType`) ou
/// valeur nulle.
fn is_error_value(v: &CFType) -> bool {
    match v.downcast_ref::<AXValue>() {
        // SAFETY : lecture du type d'une valeur valide.
        Some(ax) => (unsafe { ax.r#type() }) == AXValueType::AXError,
        None => false,
    }
}

fn text(v: Option<&CFRetained<CFType>>) -> Option<String> {
    let s = v?.downcast_ref::<CFString>()?.to_string();
    (!s.is_empty()).then_some(s)
}

fn boolean(v: Option<&CFRetained<CFType>>) -> Option<bool> {
    let v = v?;
    if let Some(b) = v.downcast_ref::<CFBoolean>() {
        return Some(b.as_bool());
    }
    v.downcast_ref::<CFNumber>()?.as_i64().map(|n| n != 0)
}

fn ax_value<T: Default>(v: Option<&CFRetained<CFType>>, kind: AXValueType) -> Option<T> {
    let ax = v?.downcast_ref::<AXValue>()?;
    let mut out = T::default();
    // SAFETY : `out` a le type correspondant à `kind` (CGPoint ou CGSize).
    let ok = unsafe { ax.r#type() == kind && ax.value(kind, NonNull::from(&mut out).cast()) };
    ok.then_some(out)
}

fn url(v: Option<&CFRetained<CFType>>) -> Option<String> {
    let v = v?;
    if let Some(u) = v.downcast_ref::<CFURL>() {
        return Some(u.string().to_string());
    }
    text(Some(v))
}

/// Valeur lisible : texte, nombre ou booléen.
fn value_text(v: &CFType) -> Option<String> {
    if let Some(s) = v.downcast_ref::<CFString>() {
        let s = s.to_string();
        return (!s.is_empty()).then_some(s);
    }
    if let Some(b) = v.downcast_ref::<CFBoolean>() {
        return Some(if b.as_bool() { "1" } else { "0" }.to_string());
    }
    let n = v.downcast_ref::<CFNumber>()?;
    match n.as_i64() {
        Some(i) => Some(i.to_string()),
        None => n.as_f64().map(|f| f.to_string()),
    }
}

fn action_names(el: &AXUIElement) -> Vec<String> {
    let mut names: *const CFArray = ptr::null();
    // SAFETY : `names` est un emplacement valide, la liste rendue est à nous.
    let err = unsafe { el.copy_action_names(NonNull::from(&mut names)) };
    let Some(names) = NonNull::new(names.cast_mut()).filter(|_| err == AXError::Success) else {
        return Vec::new();
    };
    // SAFETY : liste de CFString rendue par une fonction « Copy ».
    let names: CFRetained<CFArray<CFString>> =
        unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(names)) };
    names.iter().map(|n| n.to_string()).collect()
}

/// Cadre et titre de chaque fenêtre de l'application `pid`, lus par
/// l'accessibilité (vide sans Accessibilité ou en cas d'erreur).
pub(crate) fn window_titles(pid: i32) -> Vec<(Rect, Option<String>)> {
    if trusted().is_err() {
        return Vec::new();
    }
    // SAFETY : création d'une référence vers l'application `pid`.
    let app = with_timeout(unsafe { AXUIElement::new_application(pid) }, AX_TIMEOUT_S);
    let Ok(Some(value)) = attribute(&app, "AXWindows") else {
        return Vec::new();
    };
    let Ok(array) = value.downcast::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY : les fenêtres d'une application sont des AXUIElement.
    let array: CFRetained<CFArray<AXUIElement>> = unsafe { CFRetained::cast_unchecked(array) };
    array
        .iter()
        .filter_map(|w| {
            let w = with_timeout(w, AX_TIMEOUT_S);
            let v = read_attributes(&w).ok()?;
            let p: CGPoint = ax_value(v[5].as_ref(), AXValueType::CGPoint)?;
            let s: CGSize = ax_value(v[6].as_ref(), AXValueType::CGSize)?;
            Some((Rect::new(p.x, p.y, s.width, s.height), text(v[2].as_ref())))
        })
        .collect()
}

impl AxSource for MacAx {
    fn focused_window(&self, pid: i32) -> Result<Option<AxRef>> {
        trusted()?;
        // SAFETY : création d'une référence vers l'application `pid`.
        let app = with_timeout(unsafe { AXUIElement::new_application(pid) }, AX_TIMEOUT_S);
        self.element_attribute(&app, "AXFocusedWindow")
    }

    fn children(&self, e: AxRef) -> Result<Vec<AxRef>> {
        let el = self.get(e)?;
        let Some(value) = attribute(&el, "AXChildren").map_err(failed)? else {
            return Ok(Vec::new());
        };
        let Ok(array) = value.downcast::<CFArray>() else {
            return Ok(Vec::new());
        };
        // SAFETY : les enfants d'un élément d'accessibilité sont des AXUIElement.
        let array: CFRetained<CFArray<AXUIElement>> = unsafe { CFRetained::cast_unchecked(array) };
        Ok(array.iter().map(|c| self.register(c)).collect())
    }

    fn attrs(&self, e: AxRef, want_value: bool) -> Result<AxAttrs> {
        let el = self.get(e)?;
        let v = read_attributes(&el)?;
        let role = text(v[0].as_ref()).unwrap_or_default();
        let position: Option<CGPoint> = ax_value(v[5].as_ref(), AXValueType::CGPoint);
        let size: Option<CGSize> = ax_value(v[6].as_ref(), AXValueType::CGSize);
        let frame = match (position, size) {
            (Some(p), Some(s)) => Some(Rect::new(p.x, p.y, s.width, s.height)),
            _ => None,
        };
        let mut attrs = AxAttrs {
            subrole: text(v[1].as_ref()),
            title: text(v[2].as_ref()),
            description: text(v[3].as_ref()),
            placeholder: text(v[4].as_ref()),
            value: None,
            frame,
            enabled: boolean(v[7].as_ref()).unwrap_or(true),
            focused: boolean(v[8].as_ref()).unwrap_or(false),
            actions: action_names(&el),
            url: if role == "AXWebArea" {
                url(v[9].as_ref())
            } else {
                None
            },
            role,
        };
        // Jamais la valeur d'un champ secret, même demandée.
        if want_value && !is_secure(&attrs) {
            attrs.value = attribute(&el, "AXValue")
                .map_err(failed)?
                .and_then(|v| value_text(&v));
        }
        Ok(attrs)
    }

    fn element_at(&self, p: Point) -> Result<Option<AxRef>> {
        trusted()?;
        // SAFETY : élément système, sans effet.
        let system = with_timeout(unsafe { AXUIElement::new_system_wide() }, AX_TIMEOUT_S);
        let mut found: *const AXUIElement = ptr::null();
        // SAFETY : `found` est un emplacement valide ; l'élément rendu est à nous.
        let err = unsafe {
            system.copy_element_at_position(p.x as f32, p.y as f32, NonNull::from(&mut found))
        };
        match err {
            AXError::Success => Ok(NonNull::new(found.cast_mut())
                // SAFETY : élément rendu par une fonction « Copy ».
                .map(|f| self.register(unsafe { CFRetained::from_raw(f) }))),
            AXError::NoValue => Ok(None),
            other => Err(failed(other)),
        }
    }

    fn focused_element(&self) -> Result<Option<AxRef>> {
        trusted()?;
        // SAFETY : élément système, sans effet.
        let system = with_timeout(unsafe { AXUIElement::new_system_wide() }, AX_TIMEOUT_S);
        self.element_attribute(&system, "AXFocusedUIElement")
    }

    fn press(&self, e: AxRef) -> Result<()> {
        trusted()?;
        let el = self.get(e)?;
        // SAFETY : action standard sur un élément valide.
        let err = unsafe { el.perform_action(&CFString::from_static_str("AXPress")) };
        (err == AXError::Success)
            .then_some(())
            .ok_or_else(|| failed(err))
    }

    fn set_focus(&self, e: AxRef) -> Result<()> {
        trusted()?;
        let el = self.get(e)?;
        // SAFETY : attribut booléen sur un élément valide.
        let err = unsafe {
            el.set_attribute_value(
                &CFString::from_static_str("AXFocused"),
                CFBoolean::new(true),
            )
        };
        (err == AXError::Success)
            .then_some(())
            .ok_or_else(|| failed(err))
    }

    fn release_except(&self, keep: &[AxRef]) {
        let keep: HashSet<u64> = keep.iter().map(|r| r.0).collect();
        self.handles().by_ref.retain(|r, _| keep.contains(r));
    }
}
