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
}

impl FakeWindows {
    pub fn new(windows: Vec<WindowInfo>, frontmost: Option<AppInfo>, url: WebUrl) -> Self {
        Self {
            windows: Mutex::new(windows),
            frontmost: Mutex::new(frontmost),
            url: Mutex::new(url),
        }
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
            ..FakeAxElement::default()
        });
        if let Some(p) = parent {
            els[p.0 as usize].children.push(r);
        }
        r
    }

    /// Fenêtre active de `pid`.
    pub fn set_window(&self, pid: i32, window: AxRef) {
        self.windows.lock().unwrap().insert(pid, window);
    }

    pub fn set_attrs(&self, e: AxRef, attrs: AxAttrs) {
        self.elements.lock().unwrap()[e.0 as usize].attrs = attrs;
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
