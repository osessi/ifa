//! Faux de chaque trait, pour les tests (feature `fakes`, et `cfg(test)`).
//! Ils ne touchent jamais l'OS.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use crate::ax::{AxAttrs, AxRef, AxSource};
use crate::capture::{CaptureRequest, ScreenCapture};
use crate::geometry::{DisplayLayout, DisplaySource};
use crate::image::RawFrame;
use crate::permissions::{PermissionProbe, PermissionRequester};
use crate::privacy::{WebUrl, WindowSource};
use crate::types::{
    AppInfo, DisplayInfo, Permission, PermissionState, PermissionStatus, Point, Rect, WindowInfo,
};
use crate::{Result, ScreenError};

/// État des autorisations réglable par le test.
#[derive(Debug)]
pub struct FakePermissions {
    pub status: Mutex<PermissionStatus>,
}

impl FakePermissions {
    pub fn new(status: PermissionStatus) -> Self {
        Self {
            status: Mutex::new(status),
        }
    }

    /// Toutes les autorisations accordées.
    pub fn granted() -> Self {
        Self::new(PermissionStatus {
            screen_recording: PermissionState::Granted,
            accessibility: PermissionState::Granted,
        })
    }

    pub fn set(&self, p: Permission, state: PermissionState) {
        self.status.lock().unwrap().set(p, state);
    }
}

impl PermissionProbe for FakePermissions {
    fn status(&self) -> PermissionStatus {
        *self.status.lock().unwrap()
    }
}

/// Appel reçu par [`FakeRequester`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequesterCall {
    Request(Permission),
    OpenSettings(Permission),
}

/// Requêtes enregistrées, sans effet sur l'OS.
#[derive(Debug, Default)]
pub struct FakeRequester {
    pub calls: Mutex<Vec<RequesterCall>>,
}

impl FakeRequester {
    pub fn calls(&self) -> Vec<RequesterCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl PermissionRequester for FakeRequester {
    fn request(&self, p: Permission) {
        self.calls.lock().unwrap().push(RequesterCall::Request(p));
    }

    fn open_settings(&self, p: Permission) {
        self.calls
            .lock()
            .unwrap()
            .push(RequesterCall::OpenSettings(p));
    }
}

/// Configuration d'écrans réglable par le test (branchement, échelle…).
#[derive(Debug)]
pub struct FakeDisplays {
    pub layout: Mutex<DisplayLayout>,
}

impl FakeDisplays {
    pub fn new(layout: DisplayLayout) -> Self {
        Self {
            layout: Mutex::new(layout),
        }
    }

    /// Un écran principal Retina de 1440 × 900 points.
    pub fn retina() -> Self {
        Self::new(DisplayLayout {
            displays: vec![DisplayInfo::from_native(
                1,
                Rect::new(0.0, 0.0, 1440.0, 900.0),
                2880,
                1800,
                true,
            )],
        })
    }

    pub fn set(&self, layout: DisplayLayout) {
        *self.layout.lock().unwrap() = layout;
    }
}

impl DisplaySource for FakeDisplays {
    fn layout(&self) -> Result<DisplayLayout> {
        Ok(self.layout.lock().unwrap().clone())
    }
}

/// Fenêtres, application active et URL réglables par le test.
#[derive(Debug, Default)]
pub struct FakeWindows {
    pub windows: Mutex<Vec<WindowInfo>>,
    pub frontmost: Mutex<Option<AppInfo>>,
    pub url: Mutex<WebUrl>,
    /// Windows that exist but are not on screen (minimised, hidden, other Space).
    pub hidden: Mutex<Vec<WindowInfo>>,
    /// Pids passed to [`WindowSource::activate`], in order.
    pub activated: Mutex<Vec<i32>>,
}

impl FakeWindows {
    pub fn new(windows: Vec<WindowInfo>, frontmost: Option<AppInfo>, url: WebUrl) -> Self {
        Self {
            windows: Mutex::new(windows),
            frontmost: Mutex::new(frontmost),
            url: Mutex::new(url),
            hidden: Mutex::default(),
            activated: Mutex::default(),
        }
    }

    pub fn activated(&self) -> Vec<i32> {
        self.activated.lock().unwrap().clone()
    }

    /// Takes window `id` off screen; it still exists.
    pub fn hide(&self, id: u32) {
        let mut on = self.windows.lock().unwrap();
        if let Some(i) = on.iter().position(|w| w.id == id) {
            self.hidden.lock().unwrap().push(on.remove(i));
        }
    }

    /// Puts a hidden window back on screen (at the back).
    pub fn show(&self, id: u32) {
        let mut hidden = self.hidden.lock().unwrap();
        if let Some(i) = hidden.iter().position(|w| w.id == id) {
            self.windows.lock().unwrap().push(hidden.remove(i));
        }
    }

    /// Window `id` no longer exists.
    pub fn close(&self, id: u32) {
        self.windows.lock().unwrap().retain(|w| w.id != id);
        self.hidden.lock().unwrap().retain(|w| w.id != id);
    }

    pub fn set_windows(&self, windows: Vec<WindowInfo>) {
        *self.windows.lock().unwrap() = windows;
    }

    pub fn set_frontmost(&self, app: Option<AppInfo>) {
        *self.frontmost.lock().unwrap() = app;
    }

    pub fn set_url(&self, url: WebUrl) {
        *self.url.lock().unwrap() = url;
    }
}

impl WindowSource for FakeWindows {
    fn windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(self.windows.lock().unwrap().clone())
    }

    fn frontmost(&self) -> Result<Option<AppInfo>> {
        Ok(self.frontmost.lock().unwrap().clone())
    }

    /// L'adresse réglée, seulement si `pid` est l'application active du
    /// faux (sinon `Unreadable`, comme l'implémentation réelle).
    fn focused_window_url(&self, pid: i32) -> WebUrl {
        let front = self.frontmost.lock().unwrap().as_ref().map(|a| a.pid);
        if front != Some(pid) {
            return WebUrl::Unreadable;
        }
        self.url.lock().unwrap().clone()
    }

    fn window_exists(&self, pid: i32, id: u32) -> Result<bool> {
        let is = |w: &WindowInfo| w.owner.pid == pid && w.id == id;
        Ok(self.windows.lock().unwrap().iter().any(is)
            || self.hidden.lock().unwrap().iter().any(is))
    }
    fn activate(&self, pid: i32) -> Result<()> {
        self.activated.lock().unwrap().push(pid);
        Ok(())
    }
}

/// Capture qui rend toujours la même image (ou la même erreur) et
/// enregistre les demandes reçues.
#[derive(Debug)]
pub struct FakeCapture {
    pub result: Mutex<Result<RawFrame>>,
    pub requests: Mutex<Vec<CaptureRequest>>,
}

impl FakeCapture {
    pub fn new(frame: RawFrame) -> Self {
        Self {
            result: Mutex::new(Ok(frame)),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn failing(err: ScreenError) -> Self {
        Self {
            result: Mutex::new(Err(err)),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn set(&self, result: Result<RawFrame>) {
        *self.result.lock().unwrap() = result;
    }

    pub fn requests(&self) -> Vec<CaptureRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl ScreenCapture for FakeCapture {
    fn capture(&self, req: &CaptureRequest) -> Result<RawFrame> {
        self.requests.lock().unwrap().push(req.clone());
        self.result.lock().unwrap().clone()
    }
}

/// A [`crate::ModelCapture`] over `capture`, shared with the test.
pub fn model_capture(capture: std::sync::Arc<FakeCapture>) -> crate::ModelCapture {
    struct Shared(std::sync::Arc<FakeCapture>);
    impl ScreenCapture for Shared {
        fn capture(&self, req: &CaptureRequest) -> Result<RawFrame> {
            self.0.capture(req)
        }
    }
    crate::ModelCapture::new(Box::new(Shared(capture)))
}

/// Envoi d'événements enregistré, sans rien envoyer au système. Valide
/// chaque événement comme l'envoi réel, suit les touches et le bouton
/// enfoncés ; le pointeur suit les déplacements et les clics ; les pauses
/// ne bloquent pas.
#[derive(Debug)]
pub struct RecordingPoster {
    events: Mutex<Vec<crate::input::InputEvent>>,
    cursor: Mutex<crate::types::Point>,
    held: Mutex<crate::input::HeldInputs>,
}

impl RecordingPoster {
    pub fn new(cursor: crate::types::Point) -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            cursor: Mutex::new(cursor),
            held: Mutex::new(crate::input::HeldInputs::default()),
        }
    }

    /// Touches et bouton encore enfoncés.
    pub fn held(&self) -> crate::input::HeldInputs {
        self.held.lock().unwrap().clone()
    }

    /// Événements reçus, dans l'ordre.
    pub fn events(&self) -> Vec<crate::input::InputEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl crate::input::EventPoster for RecordingPoster {
    fn post(&self, ev: &crate::input::InputEvent) -> Result<()> {
        use crate::input::InputEvent;
        crate::input::validate_event(ev)?;
        self.held.lock().unwrap().track(ev);
        if let InputEvent::MouseMove(p)
        | InputEvent::MouseDown(_, p, _)
        | InputEvent::MouseUp(_, p, _)
        | InputEvent::Scroll { at: p, .. } = ev
        {
            *self.cursor.lock().unwrap() = *p;
        }
        self.events.lock().unwrap().push(ev.clone());
        Ok(())
    }

    fn cursor(&self) -> Result<crate::types::Point> {
        Ok(*self.cursor.lock().unwrap())
    }

    fn release_all(&self) -> Result<()> {
        let at = *self.cursor.lock().unwrap();
        let plan = self.held.lock().unwrap().take_release_plan(at);
        self.events.lock().unwrap().extend(plan);
        Ok(())
    }
}

/// Address opener that records each address instead of opening it.
#[derive(Debug, Default)]
pub struct RecordingOpener {
    opened: Mutex<Vec<String>>,
}

impl RecordingOpener {
    /// Addresses opened, in order.
    pub fn opened(&self) -> Vec<String> {
        self.opened.lock().unwrap().clone()
    }
}

impl crate::open::UrlOpener for RecordingOpener {
    fn open(&self, url: &str) -> Result<()> {
        self.opened.lock().unwrap().push(url.to_string());
        Ok(())
    }
}

/// Disposition du clavier simulée : caractère → code de touche.
#[derive(Debug, Clone, Default)]
pub struct FakeLayout {
    map: std::collections::HashMap<char, u16>,
}

/// Lettres et chiffres d'un clavier américain (ANSI), codes `kVK_ANSI_*`.
#[rustfmt::skip]
const US_KEYS: &[(char, u16)] = &[
    ('a', 0), ('s', 1), ('d', 2), ('f', 3), ('h', 4), ('g', 5), ('z', 6), ('x', 7),
    ('c', 8), ('v', 9), ('b', 11), ('q', 12), ('w', 13), ('e', 14), ('r', 15),
    ('y', 16), ('t', 17), ('1', 18), ('2', 19), ('3', 20), ('4', 21), ('6', 22),
    ('5', 23), ('=', 24), ('9', 25), ('7', 26), ('-', 27), ('8', 28), ('0', 29),
    (']', 30), ('o', 31), ('u', 32), ('[', 33), ('i', 34), ('p', 35), ('l', 37),
    ('j', 38), ('\'', 39), ('k', 40), (';', 41), ('\\', 42), (',', 43), ('/', 44),
    ('n', 45), ('m', 46), ('.', 47), ('`', 50),
];

impl FakeLayout {
    pub fn new(pairs: &[(char, u16)]) -> Self {
        Self {
            map: pairs.iter().copied().collect(),
        }
    }

    /// Clavier américain.
    pub fn us() -> Self {
        Self::new(US_KEYS)
    }

    /// Clavier français AZERTY (lettres) : A et Q, Z et W échangés, M à la
    /// place du point-virgule.
    pub fn azerty() -> Self {
        let mut layout = Self::new(
            &US_KEYS
                .iter()
                .copied()
                .filter(|(c, _)| c.is_ascii_lowercase())
                .collect::<Vec<_>>(),
        );
        for (c, code) in [
            ('a', 12),
            ('q', 0),
            ('z', 13),
            ('w', 6),
            ('m', 41),
            (',', 46),
        ] {
            layout.map.insert(c, code);
        }
        layout
    }
}

impl crate::input::KeyboardLayout for FakeLayout {
    fn keycode_for(&self, c: char) -> Option<u16> {
        self.map.get(&c).copied()
    }
}

/// Élément d'un [`FakeAx`].
#[derive(Debug, Clone, Default)]
struct FakeAxElement {
    attrs: AxAttrs,
    /// Attributs rendus à la seconde lecture (avec valeur), s'ils diffèrent.
    on_value_read: Option<AxAttrs>,
    children: Vec<AxRef>,
    parent: Option<AxRef>,
    /// Processus propriétaire ([`FakeAx::set_pid`]) ; sinon celui de la
    /// fenêtre ([`FakeAx::set_window`]) dont il descend.
    pid: Option<i32>,
    broken: bool,
    children_broken: bool,
}

/// Arbre d'accessibilité programmé. Enregistre chaque demande d'attributs
/// (`want_value` compris), les pressions et les prises de focus. Chaque
/// appel avance une horloge virtuelle de [`FakeAx::set_delay`] ; un test
/// la lit par [`FakeAx::elapsed`] (horloge injectée dans
/// `build_snapshot_with_clock`). Quand la valeur est demandée, le faux la
/// rend même pour un champ secret : c'est au code testé de ne pas la
/// demander.
#[derive(Debug, Default)]
pub struct FakeAx {
    elements: Mutex<Vec<FakeAxElement>>,
    windows: Mutex<HashMap<i32, AxRef>>,
    focused: Mutex<Option<AxRef>>,
    attr_calls: Mutex<Vec<(AxRef, bool)>>,
    pressed: Mutex<Vec<AxRef>>,
    focus_calls: Mutex<Vec<AxRef>>,
    kept: Mutex<Option<Vec<AxRef>>>,
    /// Poignées oubliées par `release_except`, jusqu'à ce qu'elles soient
    /// rendues de nouveau (comme `MacAx`, qui en crée de nouvelles).
    released: Mutex<std::collections::HashSet<AxRef>>,
    delay: Mutex<Duration>,
    elapsed: Mutex<Duration>,
}

impl FakeAx {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ajoute un élément, enfant de `parent` s'il est donné.
    pub fn add(&self, parent: Option<AxRef>, attrs: AxAttrs) -> AxRef {
        let mut els = self.elements.lock().unwrap();
        let r = AxRef(els.len() as u64);
        els.push(FakeAxElement {
            attrs,
            parent,
            ..FakeAxElement::default()
        });
        if let Some(p) = parent {
            let pid = els[p.0 as usize].pid;
            els[p.0 as usize].children.push(r);
            els[r.0 as usize].pid = pid;
        }
        r
    }

    /// Processus propriétaire de `e` (et des éléments ajoutés ensuite sous lui).
    pub fn set_pid(&self, e: AxRef, pid: Option<i32>) {
        self.elements.lock().unwrap()[e.0 as usize].pid = pid;
    }

    /// Fenêtre active de `pid`.
    pub fn set_window(&self, pid: i32, window: AxRef) {
        self.windows.lock().unwrap().insert(pid, window);
        self.set_pid_tree(window, pid);
    }

    /// `pid` pour `e` et ses descendants sans processus.
    fn set_pid_tree(&self, e: AxRef, pid: i32) {
        let mut els = self.elements.lock().unwrap();
        let mut stack = vec![e];
        while let Some(r) = stack.pop() {
            let el = &mut els[r.0 as usize];
            if r == e || el.pid.is_none() {
                el.pid = Some(pid);
                stack.extend(el.children.iter().copied());
            }
        }
    }

    /// Children of `e`, in order.
    pub fn kids(&self, e: AxRef) -> Vec<AxRef> {
        self.elements.lock().unwrap()[e.0 as usize].children.clone()
    }

    pub fn parent_of(&self, e: AxRef) -> Option<AxRef> {
        self.elements.lock().unwrap()[e.0 as usize].parent
    }

    pub fn attrs_of(&self, e: AxRef) -> AxAttrs {
        self.elements.lock().unwrap()[e.0 as usize].attrs.clone()
    }

    pub fn set_attrs(&self, e: AxRef, attrs: AxAttrs) {
        self.elements.lock().unwrap()[e.0 as usize].attrs = attrs;
    }

    /// Value of `e` (`AXValue`), as read when the value is asked for.
    pub fn set_value(&self, e: AxRef, value: Option<&str>) {
        self.elements.lock().unwrap()[e.0 as usize].attrs.value = value.map(String::from);
    }

    /// Moves `e` (and its subtree) under `parent`, as its last child.
    pub fn reparent(&self, e: AxRef, parent: AxRef) {
        let mut els = self.elements.lock().unwrap();
        if let Some(old) = els[e.0 as usize].parent {
            els[old.0 as usize].children.retain(|&c| c != e);
        }
        els[parent.0 as usize].children.push(e);
        els[e.0 as usize].parent = Some(parent);
    }

    /// Lecture de `e` en erreur.
    pub fn break_element(&self, e: AxRef) {
        self.elements.lock().unwrap()[e.0 as usize].broken = true;
    }

    /// Lecture des enfants de `e` en erreur.
    pub fn break_children(&self, e: AxRef) {
        self.elements.lock().unwrap()[e.0 as usize].children_broken = true;
    }

    /// L'élément change entre les deux lectures : `attrs` est rendu quand la
    /// valeur est demandée.
    pub fn set_attrs_on_value_read(&self, e: AxRef, attrs: AxAttrs) {
        self.elements.lock().unwrap()[e.0 as usize].on_value_read = Some(attrs);
    }

    pub fn set_focused(&self, e: Option<AxRef>) {
        *self.focused.lock().unwrap() = e;
    }

    /// Durée virtuelle de chaque appel.
    pub fn set_delay(&self, d: Duration) {
        *self.delay.lock().unwrap() = d;
    }

    /// Temps virtuel écoulé depuis la création.
    pub fn elapsed(&self) -> Duration {
        *self.elapsed.lock().unwrap()
    }

    /// Demandes d'attributs reçues : `(élément, want_value)`.
    pub fn attr_calls(&self) -> Vec<(AxRef, bool)> {
        self.attr_calls.lock().unwrap().clone()
    }

    pub fn pressed(&self) -> Vec<AxRef> {
        self.pressed.lock().unwrap().clone()
    }

    pub fn focus_calls(&self) -> Vec<AxRef> {
        self.focus_calls.lock().unwrap().clone()
    }

    /// Poignées gardées au dernier `release_except`.
    pub fn kept(&self) -> Option<Vec<AxRef>> {
        self.kept.lock().unwrap().clone()
    }

    fn tick(&self) {
        let d = *self.delay.lock().unwrap();
        *self.elapsed.lock().unwrap() += d;
    }

    /// Poignée rendue au code testé : de nouveau valable.
    fn hand_out(&self, e: AxRef) -> AxRef {
        self.released.lock().unwrap().remove(&e);
        e
    }

    fn element(&self, e: AxRef) -> Result<FakeAxElement> {
        if self.released.lock().unwrap().contains(&e) {
            return Err(ScreenError::StaleSnapshot);
        }
        let el = self
            .elements
            .lock()
            .unwrap()
            .get(e.0 as usize)
            .cloned()
            .ok_or_else(|| ScreenError::Failed("élément disparu".into()))?;
        if el.broken {
            return Err(ScreenError::Timeout);
        }
        Ok(el)
    }
}

impl AxSource for FakeAx {
    fn focused_window(&self, pid: i32) -> Result<Option<AxRef>> {
        self.tick();
        let w = self.windows.lock().unwrap().get(&pid).copied();
        Ok(w.map(|w| self.hand_out(w)))
    }

    fn children(&self, e: AxRef) -> Result<Vec<AxRef>> {
        self.tick();
        let el = self.element(e)?;
        if el.children_broken {
            return Err(ScreenError::Timeout);
        }
        Ok(el.children.into_iter().map(|c| self.hand_out(c)).collect())
    }

    fn attrs(&self, e: AxRef, want_value: bool) -> Result<AxAttrs> {
        self.tick();
        self.attr_calls.lock().unwrap().push((e, want_value));
        let el = self.element(e)?;
        let mut attrs = match (want_value, el.on_value_read) {
            (true, Some(changed)) => changed,
            _ => el.attrs,
        };
        if !want_value {
            attrs.value = None;
        }
        Ok(attrs)
    }

    /// Dernier élément ajouté dont le cadre contient `p`.
    fn element_at(&self, p: Point) -> Result<Option<AxRef>> {
        self.tick();
        let els = self.elements.lock().unwrap();
        Ok(els
            .iter()
            .enumerate()
            .rev()
            .find(|(_, el)| el.attrs.frame.is_some_and(|f| f.contains(p)))
            .map(|(i, _)| AxRef(i as u64))
            .map(|r| self.hand_out(r)))
    }

    fn focused_element(&self) -> Result<Option<AxRef>> {
        self.tick();
        let f = *self.focused.lock().unwrap();
        Ok(f.map(|f| self.hand_out(f)))
    }

    fn pid_of(&self, e: AxRef) -> Result<Option<i32>> {
        self.tick();
        Ok(self.element(e)?.pid)
    }

    fn press(&self, e: AxRef) -> Result<()> {
        self.tick();
        self.element(e)?;
        self.pressed.lock().unwrap().push(e);
        Ok(())
    }

    fn set_focus(&self, e: AxRef) -> Result<()> {
        self.tick();
        self.element(e)?;
        self.focus_calls.lock().unwrap().push(e);
        *self.focused.lock().unwrap() = Some(e);
        Ok(())
    }

    fn parent(&self, e: AxRef) -> Result<Option<AxRef>> {
        self.tick();
        Ok(self.element(e)?.parent.map(|p| self.hand_out(p)))
    }

    fn release_except(&self, keep: &[AxRef]) {
        *self.kept.lock().unwrap() = Some(keep.to_vec());
        let all = self.elements.lock().unwrap().len() as u64;
        let mut released = self.released.lock().unwrap();
        released.clear();
        released.extend((0..all).map(AxRef).filter(|r| !keep.contains(r)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_displays_follow_changes() {
        let fake = FakeDisplays::retina();
        let before = fake.layout().unwrap();
        assert_eq!(before.displays[0].scale, 2.0);

        let mut after = before.clone();
        after.displays[0] =
            DisplayInfo::from_native(1, Rect::new(0.0, 0.0, 1440.0, 900.0), 1440, 900, true);
        fake.set(after.clone());
        assert_eq!(fake.layout().unwrap(), after);
        assert_ne!(before.fingerprint(), after.fingerprint());
    }

    #[test]
    fn fakes_permission_status_roundtrip() {
        let fake = FakePermissions::granted();
        assert_eq!(
            fake.status().get(Permission::ScreenRecording),
            PermissionState::Granted
        );

        fake.set(Permission::ScreenRecording, PermissionState::Denied);
        let status = fake.status();
        assert_eq!(status.screen_recording, PermissionState::Denied);
        assert_eq!(status.accessibility, PermissionState::Granted);
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            r#"{"screenRecording":"denied","accessibility":"granted"}"#
        );

        let back: PermissionStatus =
            serde_json::from_str(r#"{"screenRecording":"denied","accessibility":"granted"}"#)
                .unwrap();
        assert_eq!(back, status);
    }

    #[test]
    fn fake_requester_records_calls() {
        let fake = FakeRequester::default();
        fake.request(Permission::Accessibility);
        fake.open_settings(Permission::ScreenRecording);
        assert_eq!(
            fake.calls(),
            vec![
                RequesterCall::Request(Permission::Accessibility),
                RequesterCall::OpenSettings(Permission::ScreenRecording),
            ]
        );
    }

    #[test]
    fn fake_capture_records_requests() {
        use crate::capture::CaptureTarget;
        let frame = RawFrame::new(2, 1, vec![0; 8], Rect::new(0.0, 0.0, 2.0, 1.0), 1.0).unwrap();
        let fake = FakeCapture::new(frame.clone());
        let req = CaptureRequest {
            target: CaptureTarget::Display(1),
            exclude_pids: vec![9],
        };
        let got = fake.capture(&req).unwrap();
        assert_eq!(
            (got.width(), got.height(), got.region()),
            (2, 1, frame.region())
        );
        fake.set(Err(ScreenError::Timeout));
        assert_eq!(fake.capture(&req).err(), Some(ScreenError::Timeout));
        assert_eq!(fake.requests(), vec![req.clone(), req]);
    }

    #[test]
    fn fake_windows_follow_changes() {
        let fake = FakeWindows::default();
        assert_eq!(fake.windows().unwrap(), vec![]);
        assert_eq!(fake.frontmost().unwrap(), None);
        assert_eq!(fake.focused_window_url(7), WebUrl::Unreadable);

        let app = AppInfo {
            pid: 7,
            bundle_id: Some("org.exemple.app".into()),
            name: "Exemple".into(),
        };
        let w = WindowInfo {
            id: 1,
            owner: app.clone(),
            bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
            layer: 0,
            title: None,
            on_screen: true,
        };
        fake.set_windows(vec![w.clone()]);
        fake.set_frontmost(Some(app.clone()));
        fake.set_url(WebUrl::Url("https://exemple.org/".into()));
        assert_eq!(fake.windows().unwrap(), vec![w]);
        assert_eq!(fake.frontmost().unwrap(), Some(app));
        assert_eq!(
            fake.focused_window_url(7),
            WebUrl::Url("https://exemple.org/".into())
        );
        // Autre application au premier plan : adresse écartée.
        assert_eq!(fake.focused_window_url(8), WebUrl::Unreadable);
    }
}

type InterruptCallback = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Écoute de la souris simulée : le test déclenche l'interruption par
/// [`FakeActivityWatch::interrupt`] ; sans effet une fois le garde détruit.
#[derive(Default)]
pub struct FakeActivityWatch {
    callback: std::sync::Arc<Mutex<Option<InterruptCallback>>>,
}

impl FakeActivityWatch {
    pub fn new() -> Self {
        Self::default()
    }

    /// Vrai entre `start` et la destruction du garde.
    pub fn is_watching(&self) -> bool {
        self.callback.lock().unwrap().is_some()
    }

    /// Simule une reprise en main par l'utilisateur.
    pub fn interrupt(&self) {
        let callback = self.callback.lock().unwrap().clone();
        if let Some(callback) = callback {
            callback();
        }
    }
}

impl std::fmt::Debug for FakeActivityWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeActivityWatch")
            .field("watching", &self.is_watching())
            .finish()
    }
}

impl crate::interrupt::ActivityWatch for FakeActivityWatch {
    fn start(
        &self,
        on_interrupt: Box<dyn Fn() + Send + Sync>,
    ) -> Result<crate::interrupt::WatchGuard> {
        *self.callback.lock().unwrap() = Some(std::sync::Arc::from(on_interrupt));
        let callback = std::sync::Arc::clone(&self.callback);
        Ok(crate::interrupt::WatchGuard::new(move || {
            *callback.lock().unwrap() = None;
        }))
    }
}

/// Horloge virtuelle : `sleep_ms` avance le temps sans dormir.
#[derive(Debug, Default)]
pub struct FakeClock {
    now: Mutex<u64>,
}

impl FakeClock {
    pub fn new() -> Self {
        Self::default()
    }
}

impl crate::session::SessionClock for FakeClock {
    fn now_ms(&self) -> u64 {
        *self.now.lock().unwrap()
    }

    fn sleep_ms(&self, ms: u64) {
        *self.now.lock().unwrap() += ms;
    }
}

/// Pid d'Ifa dans l'écran simulé ([`FakeScreen::rules`]).
pub const FAKE_IFA_PID: i32 = 900;

/// Effet d'une action reçu par la réaction programmée d'un [`FakeScreen`]
/// (après qu'il a été pris en compte).
#[derive(Debug, Clone, PartialEq)]
pub enum FakeAction {
    Posted(crate::input::InputEvent),
    Pressed(AxRef),
    Focused(AxRef),
    /// Pause de la session, en millisecondes (avant qu'elle ne reprenne).
    Slept(u64),
    /// Capture demandée (avant que l'image ne soit rendue).
    Captured,
    /// Focused window of `pid` read (the start of a tree read), before it is returned.
    WindowRead(i32),
}

type Reaction = std::sync::Arc<dyn Fn(&FakeAction) + Send + Sync>;
type ReactionSlot = std::sync::Arc<Mutex<Option<Reaction>>>;

fn react_to(slot: &ReactionSlot, action: FakeAction) {
    let reaction = slot.lock().unwrap().clone();
    if let Some(reaction) = reaction {
        reaction(&action);
    }
}

/// Elements added by [`FakeScreen::add_mail_compose`] (in a chat, every field is the region).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FakeComposeRefs {
    pub region: AxRef,
    pub to_row: AxRef,
    pub to: AxRef,
    pub cc: AxRef,
    pub subject: AxRef,
    pub header: Option<AxRef>,
}

/// An enabled element with `description` and `value`.
fn fake_el(role: &str, description: Option<&str>, value: Option<&str>, frame: Rect) -> AxAttrs {
    AxAttrs {
        role: role.into(),
        description: description.map(String::from),
        value: value.map(String::from),
        frame: Some(frame),
        enabled: true,
        ..AxAttrs::default()
    }
}

/// Éléments de l'arbre simulé d'un [`FakeScreen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FakeScreenRefs {
    /// Fenêtre « Notes ».
    pub window: AxRef,
    /// Zone de texte « Document » (focus clavier au départ).
    pub document: AxRef,
    /// Champ secret « Mot de passe ».
    pub password: AxRef,
    /// Bouton « Envoyer » (accepte `AXPress`).
    pub send: AxRef,
}

/// Écran simulé complet : un écran Retina de 1440 × 900 points, l'éditeur
/// « Notes » (pid [`FakeScreen::EDITOR_PID`]) au premier plan dans une
/// fenêtre de 800 × 600 points en (100, 50), la bulle d'Ifa (pid
/// [`FAKE_IFA_PID`]) par-dessus en (650, 520, 240 × 120), une capture
/// blanche de la fenêtre et un arbre : document, mot de passe, bouton
/// « Envoyer ». Toutes les autorisations accordées. Chaque partie est
/// réglable ; [`FakeScreen::react`] programme une réaction à chaque
/// événement envoyé, pression ou prise de focus.
pub struct FakeScreen {
    pub permissions: std::sync::Arc<FakePermissions>,
    pub displays: std::sync::Arc<FakeDisplays>,
    pub windows: std::sync::Arc<FakeWindows>,
    pub capture: std::sync::Arc<FakeCapture>,
    pub ax: std::sync::Arc<FakeAx>,
    pub poster: std::sync::Arc<RecordingPoster>,
    pub layout: std::sync::Arc<FakeLayout>,
    pub watch: std::sync::Arc<FakeActivityWatch>,
    pub opener: std::sync::Arc<RecordingOpener>,
    pub clock: std::sync::Arc<FakeClock>,
    pub refs: FakeScreenRefs,
    reaction: ReactionSlot,
}

impl std::fmt::Debug for FakeScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeScreen")
            .field("refs", &self.refs)
            .finish_non_exhaustive()
    }
}

impl Default for FakeScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeScreen {
    pub const EDITOR_PID: i32 = 100;
    /// Fenêtre de l'éditeur, en points globaux.
    pub const WINDOW: Rect = Rect {
        x: 100.0,
        y: 50.0,
        w: 800.0,
        h: 600.0,
    };
    /// Bulle d'Ifa, en points globaux.
    pub const BUBBLE: Rect = Rect {
        x: 650.0,
        y: 520.0,
        w: 240.0,
        h: 120.0,
    };

    pub fn editor() -> AppInfo {
        AppInfo {
            pid: Self::EDITOR_PID,
            bundle_id: Some("org.exemple.editeur".into()),
            name: "Éditeur".into(),
        }
    }

    pub fn new() -> Self {
        let editor = Self::editor();
        let ifa = AppInfo {
            pid: FAKE_IFA_PID,
            bundle_id: Some("org.ifa.desktop".into()),
            name: "Ifa".into(),
        };
        let windows = vec![
            WindowInfo {
                id: 9,
                owner: ifa,
                bounds: Self::BUBBLE,
                layer: 3,
                title: Some("Ifa".into()),
                on_screen: true,
            },
            WindowInfo {
                id: 1,
                owner: editor.clone(),
                bounds: Self::WINDOW,
                layer: 0,
                title: Some("Notes".into()),
                on_screen: true,
            },
        ];
        let ax = FakeAx::new();
        let el = |role: &str, title: &str, frame: Rect, actions: &[&str]| AxAttrs {
            role: role.into(),
            title: Some(title.into()),
            frame: Some(frame),
            enabled: true,
            actions: actions.iter().map(|a| a.to_string()).collect(),
            ..AxAttrs::default()
        };
        let window = ax.add(None, el("AXWindow", "Notes", Self::WINDOW, &[]));
        let document = ax.add(
            Some(window),
            AxAttrs {
                focused: true,
                ..el(
                    "AXTextArea",
                    "Document",
                    Rect::new(120.0, 100.0, 760.0, 380.0),
                    &[],
                )
            },
        );
        let password = ax.add(
            Some(window),
            el(
                "AXSecureTextField",
                "Mot de passe",
                Rect::new(120.0, 500.0, 300.0, 24.0),
                &[],
            ),
        );
        let send = ax.add(
            Some(window),
            el(
                "AXButton",
                "Envoyer",
                Rect::new(120.0, 560.0, 100.0, 30.0),
                &["AXPress"],
            ),
        );
        ax.set_window(Self::EDITOR_PID, window);
        ax.set_focused(Some(document));
        let screen = Self {
            permissions: std::sync::Arc::new(FakePermissions::granted()),
            displays: std::sync::Arc::new(FakeDisplays::retina()),
            windows: std::sync::Arc::new(FakeWindows::new(
                windows,
                Some(editor),
                WebUrl::NoWebArea,
            )),
            capture: std::sync::Arc::new(FakeCapture::failing(ScreenError::Timeout)),
            ax: std::sync::Arc::new(ax),
            poster: std::sync::Arc::new(RecordingPoster::new(Point { x: 0.0, y: 0.0 })),
            layout: std::sync::Arc::new(FakeLayout::us()),
            watch: std::sync::Arc::new(FakeActivityWatch::new()),
            opener: std::sync::Arc::new(RecordingOpener::default()),
            clock: std::sync::Arc::new(FakeClock::new()),
            refs: FakeScreenRefs {
                window,
                document,
                password,
                send,
            },
            reaction: ReactionSlot::default(),
        };
        screen.capture.set(Ok(screen.frame(&[])));
        screen
    }

    /// Règles de confidentialité de l'écran simulé (Ifa = [`FAKE_IFA_PID`]).
    pub fn rules(&self) -> crate::privacy::PrivacyRules {
        crate::privacy::PrivacyRules::new(FAKE_IFA_PID)
    }

    /// Capture blanche de la fenêtre de l'éditeur (Retina), les zones
    /// `dark` (points globaux) en noir.
    pub fn frame(&self, dark: &[Rect]) -> RawFrame {
        let r = Self::WINDOW;
        let (w, h) = ((r.w * 2.0) as u32, (r.h * 2.0) as u32);
        let mut bgra = vec![255u8; (w * h * 4) as usize];
        for d in dark {
            for y in 0..h {
                for x in 0..w {
                    let p = Point {
                        x: r.x + f64::from(x) / 2.0,
                        y: r.y + f64::from(y) / 2.0,
                    };
                    if d.contains(p) {
                        let i = ((y * w + x) * 4) as usize;
                        bgra[i..i + 3].fill(0);
                    }
                }
            }
        }
        RawFrame::new(w, h, bgra, r, 2.0).expect("image simulée valide")
    }

    /// Réaction appelée après chaque événement envoyé, pression ou prise de
    /// focus (remplace la précédente).
    pub fn react(&self, f: impl Fn(&FakeAction) + Send + Sync + 'static) {
        *self.reaction.lock().unwrap() = Some(std::sync::Arc::new(f));
    }

    /// Mail compose region (fictional Gmail): a group « Nouveau message » in the window that now
    /// holds the document (the body) and « Envoyer », a To row (label « À », chip
    /// « Awa <awa@example.com> » holding its remove button, empty field « À » labelled by it), a
    /// Cc row (label « Cc », static chip « Zinsou <zinsou@example.com> », empty field « Cc »)
    /// and « Objet » = « Rendez-vous ».
    pub fn add_mail_compose(&self) -> FakeComposeRefs {
        let region = self.add_region("Nouveau message");
        let row = |y: f64| {
            self.ax.add(
                Some(region),
                fake_el("AXGroup", None, None, Rect::new(110.0, y, 780.0, 16.0)),
            )
        };
        let to_row = row(62.0);
        self.ax.add(
            Some(to_row),
            fake_el(
                "AXStaticText",
                None,
                Some("À"),
                Rect::new(112.0, 62.0, 10.0, 16.0),
            ),
        );
        // A chip with its own name, and its remove button inside it.
        let chip = self.ax.add(
            Some(to_row),
            fake_el(
                "AXGroup",
                Some("Awa <awa@example.com>"),
                None,
                Rect::new(130.0, 62.0, 175.0, 16.0),
            ),
        );
        self.ax.add(
            Some(chip),
            AxAttrs {
                actions: vec!["AXPress".into()],
                ..fake_el(
                    "AXButton",
                    Some("Supprimer"),
                    None,
                    Rect::new(292.0, 62.0, 12.0, 16.0),
                )
            },
        );
        let to = self.ax.add(
            Some(to_row),
            AxAttrs {
                labelled_by: Some("À".into()),
                ..fake_el(
                    "AXTextField",
                    Some("À"),
                    None,
                    Rect::new(310.0, 62.0, 500.0, 16.0),
                )
            },
        );
        let cc_row = row(80.0);
        self.ax.add(
            Some(cc_row),
            fake_el(
                "AXStaticText",
                None,
                Some("Cc"),
                Rect::new(112.0, 80.0, 16.0, 16.0),
            ),
        );
        self.ax.add(
            Some(cc_row),
            fake_el(
                "AXStaticText",
                None,
                Some("Zinsou <zinsou@example.com>"),
                Rect::new(130.0, 80.0, 180.0, 16.0),
            ),
        );
        let cc = self.ax.add(
            Some(cc_row),
            AxAttrs {
                labelled_by: Some("Cc".into()),
                ..fake_el(
                    "AXTextField",
                    Some("Cc"),
                    None,
                    Rect::new(310.0, 80.0, 500.0, 16.0),
                )
            },
        );
        let subject = self.ax.add(
            Some(region),
            fake_el(
                "AXTextField",
                Some("Objet"),
                Some("Rendez-vous"),
                Rect::new(450.0, 500.0, 400.0, 24.0),
            ),
        );
        FakeComposeRefs {
            region,
            to_row,
            to,
            cc,
            subject,
            header: None,
        }
    }

    /// Chat region (fictional WhatsApp): a group « Conversation » in the window that now holds
    /// the document (the composer) and « Envoyer », under a heading whose static text is `name`.
    pub fn add_chat(&self, name: &str) -> FakeComposeRefs {
        let region = self.add_region("Conversation");
        let header = self.ax.add(
            Some(region),
            fake_el("AXHeading", None, None, Rect::new(110.0, 62.0, 780.0, 30.0)),
        );
        self.ax.add(
            Some(header),
            fake_el(
                "AXStaticText",
                None,
                Some(name),
                Rect::new(112.0, 62.0, 200.0, 30.0),
            ),
        );
        FakeComposeRefs {
            region,
            to_row: region,
            to: region,
            cc: region,
            subject: region,
            header: Some(header),
        }
    }

    fn add_region(&self, name: &str) -> AxRef {
        // A thin strip: the fake's hit test returns the last element added under a point, and
        // the region is added after the elements it now holds.
        let region = self.ax.add(
            Some(self.refs.window),
            fake_el(
                "AXGroup",
                Some(name),
                None,
                Rect::new(110.0, 58.0, 780.0, 2.0),
            ),
        );
        self.ax.reparent(self.refs.document, region);
        self.ax.reparent(self.refs.send, region);
        region
    }

    /// Parties de la session, branchées sur cet écran simulé.
    pub fn backends(&self) -> crate::session::ScreenBackends {
        use std::sync::Arc;
        crate::session::ScreenBackends {
            permissions: self.permissions.clone(),
            displays: self.displays.clone(),
            windows: self.windows.clone(),
            capture: Arc::new(crate::capture::ModelCapture::new(Box::new(SharedCapture {
                inner: self.capture.clone(),
                reaction: self.reaction.clone(),
            }))),
            ax: Arc::new(ReactingAx {
                inner: self.ax.clone(),
                reaction: self.reaction.clone(),
            }),
            poster: Arc::new(ReactingPoster {
                inner: self.poster.clone(),
                reaction: self.reaction.clone(),
            }),
            layout: self.layout.clone(),
            watch: self.watch.clone(),
            opener: self.opener.clone(),
            clock: Arc::new(ReactingClock {
                inner: self.clock.clone(),
                reaction: self.reaction.clone(),
            }),
        }
    }
}

struct ReactingClock {
    inner: std::sync::Arc<FakeClock>,
    reaction: ReactionSlot,
}

impl crate::session::SessionClock for ReactingClock {
    fn now_ms(&self) -> u64 {
        crate::session::SessionClock::now_ms(self.inner.as_ref())
    }

    fn sleep_ms(&self, ms: u64) {
        crate::session::SessionClock::sleep_ms(self.inner.as_ref(), ms);
        react_to(&self.reaction, FakeAction::Slept(ms));
    }
}

/// [`FakeCapture`] partagée avec le test.
struct SharedCapture {
    inner: std::sync::Arc<FakeCapture>,
    reaction: ReactionSlot,
}

impl ScreenCapture for SharedCapture {
    fn capture(&self, req: &CaptureRequest) -> Result<RawFrame> {
        react_to(&self.reaction, FakeAction::Captured);
        self.inner.capture(req)
    }
}

struct ReactingPoster {
    inner: std::sync::Arc<RecordingPoster>,
    reaction: ReactionSlot,
}

impl crate::input::EventPoster for ReactingPoster {
    fn post(&self, ev: &crate::input::InputEvent) -> Result<()> {
        self.inner.post(ev)?;
        react_to(&self.reaction, FakeAction::Posted(ev.clone()));
        Ok(())
    }

    fn cursor(&self) -> Result<Point> {
        self.inner.cursor()
    }

    fn release_all(&self) -> Result<()> {
        self.inner.release_all()
    }
}

struct ReactingAx {
    inner: std::sync::Arc<FakeAx>,
    reaction: ReactionSlot,
}

impl AxSource for ReactingAx {
    fn focused_window(&self, pid: i32) -> Result<Option<AxRef>> {
        react_to(&self.reaction, FakeAction::WindowRead(pid));
        self.inner.focused_window(pid)
    }

    fn children(&self, e: AxRef) -> Result<Vec<AxRef>> {
        self.inner.children(e)
    }

    fn attrs(&self, e: AxRef, want_value: bool) -> Result<AxAttrs> {
        self.inner.attrs(e, want_value)
    }

    fn element_at(&self, p: Point) -> Result<Option<AxRef>> {
        self.inner.element_at(p)
    }

    fn focused_element(&self) -> Result<Option<AxRef>> {
        self.inner.focused_element()
    }

    fn pid_of(&self, e: AxRef) -> Result<Option<i32>> {
        self.inner.pid_of(e)
    }

    fn press(&self, e: AxRef) -> Result<()> {
        self.inner.press(e)?;
        react_to(&self.reaction, FakeAction::Pressed(e));
        Ok(())
    }

    fn set_focus(&self, e: AxRef) -> Result<()> {
        self.inner.set_focus(e)?;
        react_to(&self.reaction, FakeAction::Focused(e));
        Ok(())
    }

    fn parent(&self, e: AxRef) -> Result<Option<AxRef>> {
        self.inner.parent(e)
    }

    fn release_except(&self, keep: &[AxRef]) {
        self.inner.release_except(keep)
    }
}

type BannerCallback = std::sync::Arc<dyn Fn(crate::calls::BannerRead) + Send + Sync>;
type EndedCallback = Box<dyn Fn() + Send + Sync>;

/// Banner observer for tests: [`FakeBannerWatch::untrusted`] acts like Accessibility not granted (nothing
/// is created) until [`FakeBannerWatch::set_trusted`]; [`FakeBannerWatch::show`] delivers a banner
/// while it observes; [`FakeBannerWatch::die`] acts like Notification Center ending.
/// [`FakeBannerWatch::show_read`] delivers a banner with controls; presses are recorded
/// ([`FakeBannerWatch::presses`]) and answered with [`FakeBannerWatch::set_press_result`].
#[derive(Default)]
pub struct FakeBannerWatch {
    untrusted: std::sync::atomic::AtomicBool,
    callback: std::sync::Arc<Mutex<Option<BannerCallback>>>,
    ended: Mutex<Option<EndedCallback>>,
    starts: std::sync::atomic::AtomicUsize,
    presses: Mutex<Vec<(crate::calls::BannerToken, usize)>>,
    press_result: Mutex<Option<crate::ScreenError>>,
}

impl FakeBannerWatch {
    pub fn new() -> Self {
        Self::default()
    }

    /// Accessibility not granted: `start` fails and observes nothing.
    pub fn untrusted() -> Self {
        let w = Self::default();
        w.set_trusted(false);
        w
    }

    /// Accessibility granted (`true`) or withdrawn.
    pub fn set_trusted(&self, trusted: bool) {
        self.untrusted
            .store(!trusted, std::sync::atomic::Ordering::SeqCst);
    }

    /// True between a successful `start` and the guard drop (or [`Self::die`]).
    pub fn is_watching(&self) -> bool {
        self.callback.lock().unwrap().is_some()
    }

    /// Successful starts so far.
    pub fn starts(&self) -> usize {
        self.starts.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// A banner appears (ignored when not observing).
    pub fn show(&self, b: crate::banners::Banner) {
        self.show_read(crate::calls::BannerRead::plain(b));
    }

    /// A banner with its controls appears (ignored when not observing).
    pub fn show_read(&self, r: crate::calls::BannerRead) {
        let callback = self.callback.lock().unwrap().clone();
        if let Some(callback) = callback {
            callback(r);
        }
    }

    /// Presses so far: (token, control index).
    pub fn presses(&self) -> Vec<(crate::calls::BannerToken, usize)> {
        self.presses.lock().unwrap().clone()
    }

    /// Next presses fail with `err` (`None`: they succeed).
    pub fn set_press_result(&self, err: Option<crate::ScreenError>) {
        *self.press_result.lock().unwrap() = err;
    }

    /// Notification Center ends: observing stops and `ended` is called once.
    pub fn die(&self) {
        *self.callback.lock().unwrap() = None;
        if let Some(ended) = self.ended.lock().unwrap().take() {
            ended();
        }
    }
}

impl std::fmt::Debug for FakeBannerWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeBannerWatch")
            .field("watching", &self.is_watching())
            .finish()
    }
}

impl crate::banners::BannerWatch for FakeBannerWatch {
    fn start(
        &self,
        on: Box<dyn Fn(crate::banners::Banner) + Send + Sync>,
        ended: Box<dyn Fn() + Send + Sync>,
    ) -> Result<crate::interrupt::WatchGuard> {
        self.start_reads(Box::new(move |r| on(r.banner)), ended)
    }

    fn press(&self, token: crate::calls::BannerToken, control: usize) -> Result<()> {
        self.presses.lock().unwrap().push((token, control));
        match self.press_result.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn start_reads(
        &self,
        on: Box<dyn Fn(crate::calls::BannerRead) + Send + Sync>,
        ended: Box<dyn Fn() + Send + Sync>,
    ) -> Result<crate::interrupt::WatchGuard> {
        if self.untrusted.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::ScreenError::PermissionMissing(
                crate::types::Permission::Accessibility,
            ));
        }
        self.starts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *self.callback.lock().unwrap() = Some(std::sync::Arc::from(on));
        *self.ended.lock().unwrap() = Some(ended);
        let callback = std::sync::Arc::clone(&self.callback);
        Ok(crate::interrupt::WatchGuard::new(move || {
            *callback.lock().unwrap() = None;
        }))
    }
}
