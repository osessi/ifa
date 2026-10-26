//! Incoming calls (step 12, Task D3): a call banner (any app with an accept and a decline control,
//! `ifa_screen::classify_call`) shows the band's call card and Ifa says « Awa vous appelle »; the
//! owner answers with the card's buttons or by voice (« Ifa, décroche » / « Ifa, refuse »), and
//! the core presses the banner's own control.
//!
//! Answering is an external action taken on the owner's word only, under the same rules as a
//! spoken « oui » on a card (`crate::voice_confirm`): a command the voice engine verified (wake
//! word and voiceprint; an unverified short answer never answers), started after the card was
//! shown (an approval at least the click's minimum time after), heard by an engine that keeps up,
//! never during Ifa's own synthetic input, never while the Mac is locked or the lock state is
//! unknown, at most once per call, and only when `calls.answer` is on. A card click has a grant
//! click's gates (card on screen at least the minimum time, no synthetic input, Mac known unlocked)
//! and names the call it was shown for; while a call rings unanswered, another call's banner is
//! ignored, so an answer can only press the call on the card. Calls come only from known calling
//! apps, never a browser (`crate::banners::is_call_app`). The settings and the
//! phrase come from the brain (`calls.ringing`); under do-not-disturb the card shows without
//! voice, and a camera or a recorder in use keeps Ifa silent (the microphone signal is not used:
//! another app may hold it at rest). During the call, the existing quiet-moment rules keep Ifa
//! from listening after its replies. The caller's name never reaches a log or a model.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ifa_screen::{BannerToken, CallBanner};
use serde_json::{json, Value};
use tauri::{AppHandle, Listener, Manager};

use crate::brain::Supervisor;
use crate::core_api::CoreApi;
use crate::protected::MIN_APPROVE_DELAY;
use crate::voice_confirm::{VerifiedUtterance, MAX_ENGINE_LAG};

/// Setting: incoming calls are announced (on unless set to `false`).
pub const ANNOUNCE_KEY: &str = "calls.announce";
/// A ringing call is forgotten after this long (a call banner stays about 30 s).
pub const RING_TTL: Duration = Duration::from_secs(45);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallAction {
    Answer,
    Decline,
}

impl CallAction {
    fn name(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::Decline => "decline",
        }
    }
}

const ANSWER_SAID: [&str; 11] = [
    "décroche",
    "decroche",
    "décroche l'appel",
    "decroche l'appel",
    "oui décroche",
    "oui decroche",
    "réponds",
    "reponds",
    "réponds à l'appel",
    "accepte",
    "accepte l'appel",
];
const DECLINE_SAID: [&str; 8] = [
    "refuse",
    "refuse l'appel",
    "non refuse",
    "raccroche",
    "rejette",
    "rejette l'appel",
    "ne réponds pas",
    "ne reponds pas",
];

/// The call answer `text` is, when it is exactly one of the closed phrases (case, spaces, curly
/// apostrophes, commas and final punctuation aside); anything else is a command.
pub fn call_answer(text: &str) -> Option<CallAction> {
    let folded = text
        .trim()
        .trim_end_matches(['.', '!', '?', '…'])
        .replace('’', "'")
        .replace(',', " ")
        .to_lowercase();
    let folded = folded.split_whitespace().collect::<Vec<_>>().join(" ");
    if ANSWER_SAID.contains(&folded.as_str()) {
        Some(CallAction::Answer)
    } else if DECLINE_SAID.contains(&folded.as_str()) {
        Some(CallAction::Decline)
    } else {
        None
    }
}

struct Ringing {
    id: u64,
    app: String,
    caller: Option<String>,
    token: Option<BannerToken>,
    accept: Option<usize>,
    decline: Option<usize>,
    /// When the banner came (the ring's lifetime counts from it).
    rang: Instant,
    /// When the band's card was put on screen (`None`: not yet; nothing can answer it).
    shown: Option<Instant>,
    /// `calls.answer`, from the brain's answer (off until it comes).
    answerable: bool,
    /// Answered or declined (or the press was tried): never pressed again.
    done: bool,
}

/// A new call to announce.
#[derive(Clone, PartialEq, Eq)]
pub struct Ring {
    pub id: u64,
    pub app: String,
    pub caller: Option<String>,
    pub bundle: String,
}

impl std::fmt::Debug for Ring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ring").field("id", &self.id).finish()
    }
}

/// A control to press, once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Press {
    pub id: u64,
    pub action: CallAction,
    pub token: BannerToken,
    pub control: usize,
}

/// What the core did with a spoken call answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Routed {
    Press(Press),
    /// Heard as a call answer but not taken (locked, too soon, setting off, engine lagging):
    /// the card stays for a click, and the phrase is not a command.
    Dropped,
}

/// The call ringing now, if any.
#[derive(Default)]
pub struct CallDesk {
    ringing: Mutex<Option<Ringing>>,
    next: AtomicU64,
}

impl CallDesk {
    fn live(&self, now: Instant) -> std::sync::MutexGuard<'_, Option<Ringing>> {
        let mut g = self.ringing.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref()
            .is_some_and(|r| now.saturating_duration_since(r.rang) > RING_TTL)
        {
            *g = None;
        }
        g
    }

    /// A call banner (from the observer): a new call to announce, or `None` when a call still
    /// rings unanswered. The same call posted again keeps its newer controls; another app's or
    /// caller's banner is ignored, so an answer meant for the ringing call never presses another.
    pub fn ring(&self, call: CallBanner, bundle: String, now: Instant) -> Option<Ring> {
        let mut g = self.live(now);
        if let Some(r) = g.as_mut().filter(|r| !r.done) {
            if r.app == call.app && r.caller == call.caller {
                (r.token, r.accept, r.decline) = (call.token, call.accept, call.decline);
            } else {
                log::debug!("call banner ignored: another call rings");
            }
            return None;
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        *g = Some(Ringing {
            id,
            app: call.app.clone(),
            caller: call.caller.clone(),
            token: call.token,
            accept: call.accept,
            decline: call.decline,
            rang: now,
            shown: None,
            answerable: false,
            done: false,
        });
        Some(Ring {
            id,
            app: call.app,
            caller: call.caller,
            bundle,
        })
    }

    /// The brain's `calls.answer` for call `id`.
    pub fn allow_voice(&self, id: u64, on: bool) {
        if let Some(r) = self
            .ringing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .filter(|r| r.id == id)
        {
            r.answerable = on;
        }
    }

    /// The band's card for call `id` is on screen from `now`.
    pub fn shown(&self, id: u64, now: Instant) {
        if let Some(r) = self
            .ringing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .filter(|r| r.id == id && r.shown.is_none())
        {
            r.shown = Some(now);
        }
    }

    /// Call `id` is not announced (setting off, locked): forgotten.
    pub fn forget(&self, id: u64) {
        let mut g = self.ringing.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_some_and(|r| r.id == id) {
            *g = None;
        }
    }

    /// Call `id` still rings and may be answered by voice.
    pub fn voice_open(&self, id: u64, now: Instant) -> bool {
        self.live(now)
            .as_ref()
            .is_some_and(|r| r.id == id && !r.done && r.answerable && r.shown.is_some())
    }

    /// Marks the ringing call done and gives its control for `action`, once.
    fn take(r: &mut Ringing, action: CallAction) -> Option<Press> {
        r.done = true;
        let control = match action {
            CallAction::Answer => r.accept,
            CallAction::Decline => r.decline,
        }?;
        Some(Press {
            id: r.id,
            action,
            token: r.token?,
            control,
        })
    }

    /// The card's button for call `id` (the owner's click), with a grant click's gates: the card
    /// was on screen at least [`MIN_APPROVE_DELAY`], no synthetic input of Ifa's now
    /// (`input_quiet`), the Mac known unlocked. `None`: refused, another call, none ringing, or
    /// already answered; a refused click does not use the call up.
    pub fn click(
        &self,
        action: CallAction,
        id: u64,
        locked: Option<bool>,
        input_quiet: bool,
        now: Instant,
    ) -> Option<Press> {
        let mut g = self.live(now);
        let r = g.as_mut().filter(|r| !r.done && r.id == id)?;
        let shown = r.shown?;
        if locked != Some(false)
            || !input_quiet
            || now.saturating_duration_since(shown) < MIN_APPROVE_DELAY
        {
            return None;
        }
        Self::take(r, action)
    }

    /// A verified command: `None` when it is no call answer or no call rings (it goes on as a
    /// command). `locked`: the Mac's lock state; `input_quiet(t)`: no synthetic input at `t`.
    pub fn voice(
        &self,
        u: &VerifiedUtterance,
        locked: Option<bool>,
        input_quiet: impl Fn(Instant) -> bool,
        now: Instant,
    ) -> Option<Routed> {
        let action = call_answer(u.text())?;
        let mut g = self.live(now);
        let r = g.as_mut().filter(|r| !r.done)?;
        let (Some(started), Some(heard), Some(shown)) = (u.span().0, u.span().1, r.shown) else {
            return Some(Routed::Dropped);
        };
        let min = match action {
            CallAction::Answer => MIN_APPROVE_DELAY,
            CallAction::Decline => Duration::ZERO,
        };
        if !r.answerable
            || locked != Some(false)
            || started <= shown + min
            || now.saturating_duration_since(heard) > MAX_ENGINE_LAG
            || (action == CallAction::Answer && !input_quiet(started))
        {
            return Some(Routed::Dropped);
        }
        Some(match Self::take(r, action) {
            Some(p) => Routed::Press(p),
            None => Routed::Dropped,
        })
    }
}

// --- in the app -------------------------------------------------------------------------------

/// Stored `calls.announce`: on when never set, otherwise only `true`.
pub fn stored_on(value: &Value) -> bool {
    matches!(value, Value::Null | Value::Bool(true))
}

/// Once the brain is ready: the watch runs for calls while `calls.announce` is on (off when the
/// read fails: nothing is observed for calls on a guess).
pub async fn sync(app: AppHandle) {
    let (Some(supervisor), Some(core)) = (
        app.try_state::<Supervisor>(),
        app.try_state::<Arc<CoreApi>>(),
    ) else {
        return;
    };
    let on = match supervisor
        .call("settings.get", json!({ "key": ANNOUNCE_KEY }))
        .await
    {
        Ok(r) => stored_on(r.get("value").unwrap_or(&Value::Null)),
        Err(e) => {
            log::warn!("call setting not read: {e}");
            false
        }
    };
    set_on(&core, on);
}

/// `calls.announce` saved, or read at startup.
pub fn set_on(core: &CoreApi, on: bool) {
    let active = core.banners().set_calls(on, core.denied_apps());
    log::info!("incoming calls watched: {on} (observer running: {active})");
}

/// Wires the banner watch's call sink and the card's buttons (call once, at setup).
pub fn install(app: &AppHandle) {
    let desk = Arc::new(CallDesk::default());
    app.manage(desk.clone());
    if let Some(core) = app.try_state::<Arc<CoreApi>>() {
        let (app, desk) = (app.clone(), desk.clone());
        core.banners().set_call_sink(Box::new(move |call, bundle| {
            if let Some(ring) = desk.ring(call, bundle, Instant::now()) {
                tauri::async_runtime::spawn(announce(app.clone(), desk.clone(), ring));
            }
        }));
    }
    let handle = app.clone();
    app.listen_any(crate::band::BAND_ACTION_EVENT, move |e| {
        let Ok(v) = serde_json::from_str::<Value>(e.payload()) else {
            return;
        };
        let action = match (v["kind"].as_str(), v["action"].as_str()) {
            (Some("call"), Some("answer")) => CallAction::Answer,
            (Some("call"), Some("decline")) => CallAction::Decline,
            _ => return,
        };
        let Some(core) = handle.try_state::<Arc<CoreApi>>() else {
            return;
        };
        // The card's own call: a click for another call never presses this one.
        let Some(id) = v["id"].as_u64() else {
            return;
        };
        let now = Instant::now();
        let quiet = core.screen().input_quiet(now);
        if let Some(press) = desk.click(action, id, core.locked_now(), quiet, now) {
            tauri::async_runtime::spawn(press_now(handle.clone(), press, "click"));
        }
    });
}

/// Shows the card and speaks for a new call, per the brain's settings and phrase.
async fn announce(app: AppHandle, desk: Arc<CallDesk>, ring: Ring) {
    let (Some(core), Some(supervisor)) = (
        app.try_state::<Arc<CoreApi>>(),
        app.try_state::<Supervisor>(),
    ) else {
        return;
    };
    if core.locked_now() == Some(true) {
        desk.forget(ring.id);
        log::debug!("call not announced: the Mac is locked");
        return;
    }
    let reply = supervisor
        .call(
            "calls.ringing",
            json!({ "app": cut(&ring.app), "caller": ring.caller.as_deref().map(cut) }),
        )
        .await;
    // The brain away: the card for a click, no voice, no spoken answer.
    let (announce, answer, text) = match &reply {
        Ok(r) => (
            r["announce"].as_bool().unwrap_or(false),
            r["answer"].as_bool().unwrap_or(false),
            r["text"].as_str().map(str::to_owned),
        ),
        Err(e) => {
            log::warn!("call settings not read: {e}");
            (true, false, None)
        }
    };
    if !announce {
        desk.forget(ring.id);
        return;
    }
    desk.allow_voice(ring.id, answer);
    crate::band::band_show(
        &app,
        json!({ "type": "start", "kind": "call", "ttlMs": RING_TTL.as_millis() as u64,
            "data": { "caller": ring.caller, "app": ring.app, "appId": ring.bundle,
                "callId": ring.id } }),
    );
    // Shown once the band places the card (`band_fit`), not here: it may find no room.
    let Some(text) = text else {
        return;
    };
    let (core, id) = (core.inner().clone(), ring.id);
    let _ = tauri::async_runtime::spawn_blocking(move || {
        // In a video call or recording: the card only.
        let quiet = core.quiet_now();
        if quiet.camera_in_use || quiet.recording_app.is_some() {
            return;
        }
        let Some(hub) = app.try_state::<crate::voice::VoiceHub>() else {
            return;
        };
        let said = if answer {
            let desk = desk.clone();
            hub.say_then_listen(&text, move || desk.voice_open(id, Instant::now()))
        } else {
            hub.say(&text)
        };
        if let Err(e) = said {
            log::debug!("call not spoken: {e}");
        }
    })
    .await;
}

/// The protocol's 80 characters (the caller is already bounded by the reader).
fn cut(s: &str) -> String {
    s.chars().take(80).collect()
}

/// A verified command while a call rings: true when it was a call answer (taken or not); it is
/// then not a command for the brain. An unverified short answer never answers a call.
pub fn route_utterance(app: &AppHandle, u: &crate::voice::Utterance, now: Instant) -> bool {
    let (Some(verified), Some(desk), Some(core)) = (
        u.verified.as_ref(),
        app.try_state::<Arc<CallDesk>>(),
        app.try_state::<Arc<CoreApi>>(),
    ) else {
        return false;
    };
    let routed = desk.voice(
        verified,
        core.locked_now(),
        |t| core.screen().input_quiet(t),
        now,
    );
    match routed {
        None => false,
        Some(Routed::Dropped) => {
            log::info!("spoken call answer not taken");
            true
        }
        Some(Routed::Press(press)) => {
            tauri::async_runtime::spawn(press_now(app.clone(), press, "voice"));
            true
        }
    }
}

/// Presses the banner's control, folds the card, quiets Ifa and tells the brain (audit).
async fn press_now(app: AppHandle, press: Press, via: &'static str) {
    let Some(core) = app.try_state::<Arc<CoreApi>>().map(|c| c.inner().clone()) else {
        return;
    };
    let pressed = tauri::async_runtime::spawn_blocking(move || {
        core.banners().press(press.token, press.control)
    })
    .await;
    let ok = matches!(pressed, Ok(Ok(())));
    if let Ok(Err(e)) = &pressed {
        log::info!("call {} by {via} not pressed: {e}", press.action.name());
    }
    crate::band::band_show(&app, json!({ "type": "end", "kind": "call" }));
    if let Some(hub) = app.try_state::<crate::voice::VoiceHub>() {
        hub.stop_speaking();
    }
    if let Some(supervisor) = app.try_state::<Supervisor>() {
        let params = json!({ "action": press.action.name(), "via": via, "ok": ok });
        if let Err(e) = supervisor.notify("calls.answered", params).await {
            log::debug!("call answer not sent to the brain: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(caller: &str) -> CallBanner {
        CallBanner {
            app: "FaceTime".into(),
            caller: Some(caller.into()),
            accept: Some(0),
            decline: Some(1),
            token: Some(BannerToken(7)),
        }
    }

    fn said(text: &str, at: Instant) -> VerifiedUtterance {
        VerifiedUtterance::started(text, Some(at))
    }

    const LATER: Duration = Duration::from_secs(2);

    /// A desk with one call ringing since `t0`, answerable by voice.
    fn ringing(t0: Instant) -> (CallDesk, u64) {
        let desk = CallDesk::default();
        let ring = desk
            .ring(call("Awa"), "com.apple.FaceTime".into(), t0)
            .unwrap();
        desk.allow_voice(ring.id, true);
        desk.shown(ring.id, t0);
        (desk, ring.id)
    }

    #[test]
    fn answers_are_a_closed_set() {
        for t in [
            "décroche",
            "Décroche.",
            " DECROCHE ! ",
            "Oui, décroche",
            "réponds",
            "décroche l’appel",
        ] {
            assert_eq!(call_answer(t), Some(CallAction::Answer), "{t}");
        }
        for t in ["refuse", "Raccroche.", "ne réponds pas", "non, refuse"] {
            assert_eq!(call_answer(t), Some(CallAction::Decline), "{t}");
        }
        for t in [
            "",
            "oui",
            "décroche et dis-lui que j'arrive",
            "refuse le rendez-vous",
            "appelle Awa",
        ] {
            assert_eq!(call_answer(t), None, "{t}");
        }
    }

    #[test]
    fn answer_presses_accept_only_once() {
        let t0 = Instant::now();
        let (desk, id) = ringing(t0);
        let at = t0 + Duration::from_secs(1);
        let first = desk.voice(&said("décroche", at), Some(false), |_| true, at + LATER);
        assert_eq!(
            first,
            Some(Routed::Press(Press {
                id,
                action: CallAction::Answer,
                token: BannerToken(7),
                control: 0
            }))
        );
        // Said again, clicked, or the banner posted again: never a second press.
        assert_eq!(
            desk.voice(&said("décroche", at), Some(false), |_| true, at + LATER),
            None
        );
        assert_eq!(
            desk.click(CallAction::Answer, id, Some(false), true, at + LATER),
            None
        );
        assert!(desk.ring(call("Awa"), "x".into(), at + LATER).is_some());
    }

    #[test]
    fn decline_presses_decline() {
        let t0 = Instant::now();
        let (desk, _) = ringing(t0);
        let at = t0 + Duration::from_millis(100);
        let Some(Routed::Press(p)) =
            desk.voice(&said("Refuse.", at), Some(false), |_| false, at + LATER)
        else {
            panic!("declined");
        };
        assert_eq!((p.action, p.control), (CallAction::Decline, 1));
    }

    #[test]
    fn no_answer_when_off() {
        let t0 = Instant::now();
        let desk = CallDesk::default();
        let ring = desk.ring(call("Awa"), "b".into(), t0).unwrap();
        desk.shown(ring.id, t0);
        let at = t0 + Duration::from_secs(1);
        // `calls.answer` off (or the brain's answer not come): heard, not taken, not a command.
        assert_eq!(
            desk.voice(&said("décroche", at), Some(false), |_| true, at + LATER),
            Some(Routed::Dropped)
        );
        desk.allow_voice(ring.id, false);
        assert!(!desk.voice_open(ring.id, at));
        // The owner's click still works.
        assert!(desk
            .click(CallAction::Answer, ring.id, Some(false), true, at)
            .is_some());
    }

    #[test]
    fn never_while_locked_or_unknown() {
        let t0 = Instant::now();
        let at = t0 + Duration::from_secs(1);
        for locked in [Some(true), None] {
            let (desk, _) = ringing(t0);
            assert_eq!(
                desk.voice(&said("décroche", at), locked, |_| true, at + LATER),
                Some(Routed::Dropped),
                "{locked:?}"
            );
        }
        for locked in [Some(true), None] {
            let (desk, id) = ringing(t0);
            assert_eq!(desk.click(CallAction::Answer, id, locked, true, at), None);
        }
    }

    #[test]
    fn spoken_too_soon_lagging_or_during_input_dropped() {
        let t0 = Instant::now();
        // Started before the card (or within the click's minimum time for an answer).
        let (desk, _) = ringing(t0);
        let early = t0 + Duration::from_millis(300);
        assert_eq!(
            desk.voice(
                &said("décroche", early),
                Some(false),
                |_| true,
                early + LATER
            ),
            Some(Routed::Dropped)
        );
        // Unknown capture time.
        let (desk, _) = ringing(t0);
        let u = VerifiedUtterance::started("décroche", None);
        assert_eq!(
            desk.voice(&u, Some(false), |_| true, t0 + LATER),
            Some(Routed::Dropped)
        );
        // The engine lags behind the microphone.
        let (desk, _) = ringing(t0);
        let at = t0 + Duration::from_secs(1);
        assert_eq!(
            desk.voice(
                &said("décroche", at),
                Some(false),
                |_| true,
                at + Duration::from_secs(10)
            ),
            Some(Routed::Dropped)
        );
        // Ifa's own synthetic input at that moment.
        let (desk, _) = ringing(t0);
        assert_eq!(
            desk.voice(&said("décroche", at), Some(false), |_| false, at + LATER),
            Some(Routed::Dropped)
        );
    }

    #[test]
    fn no_call_no_routing_and_ring_expires() {
        let t0 = Instant::now();
        let desk = CallDesk::default();
        assert_eq!(
            desk.voice(&said("décroche", t0), Some(false), |_| true, t0),
            None
        );
        let (desk, id) = ringing(t0);
        let late = t0 + RING_TTL + Duration::from_secs(1);
        assert!(!desk.voice_open(id, late));
        assert_eq!(
            desk.voice(&said("décroche", late), Some(false), |_| true, late),
            None
        );
        // Other commands pass through while a call rings.
        let (desk, _) = ringing(t0);
        assert_eq!(
            desk.voice(
                &said("quelle heure est-il", t0 + LATER),
                Some(false),
                |_| true,
                t0 + LATER
            ),
            None
        );
    }

    #[test]
    fn same_call_posted_again_is_not_announced_twice() {
        let t0 = Instant::now();
        let (desk, id) = ringing(t0);
        let mut again = call("Awa");
        again.token = Some(BannerToken(9));
        assert!(desk.ring(again, "b".into(), t0 + LATER).is_none());
        // Its newer controls are the ones pressed.
        let p = desk
            .click(CallAction::Decline, id, Some(false), true, t0 + LATER)
            .unwrap();
        assert_eq!(p.token, BannerToken(9));
        // Once it is answered, another caller is a new call.
        assert!(desk.ring(call("Koffi"), "b".into(), t0 + LATER).is_some());
    }

    #[test]
    fn unpressable_banner_is_announced_but_never_pressed() {
        let t0 = Instant::now();
        let desk = CallDesk::default();
        let mut c = call("Awa");
        c.token = None;
        let ring = desk.ring(c, "b".into(), t0).unwrap();
        desk.shown(ring.id, t0);
        assert_eq!(
            desk.click(CallAction::Answer, ring.id, Some(false), true, t0 + LATER),
            None
        );
    }

    #[test]
    fn click_needs_card_shown_long_enough_quiet_input_and_unlocked() {
        let t0 = Instant::now();
        let desk = CallDesk::default();
        let id = desk.ring(call("Awa"), "b".into(), t0).unwrap().id;
        // Not on screen yet: no click can be for it.
        assert_eq!(
            desk.click(CallAction::Answer, id, Some(false), true, t0 + LATER),
            None
        );
        let shown = t0 + LATER;
        desk.shown(id, shown);
        let soon = shown + Duration::from_millis(300);
        let later = shown + Duration::from_secs(1);
        for action in [CallAction::Answer, CallAction::Decline] {
            // Clicked within the minimum time, during Ifa's synthetic input, locked or unknown.
            assert_eq!(desk.click(action, id, Some(false), true, soon), None);
            assert_eq!(desk.click(action, id, Some(false), false, later), None);
            assert_eq!(desk.click(action, id, None, true, later), None);
            assert_eq!(desk.click(action, id, Some(true), true, later), None);
        }
        // Refused clicks never use up the call.
        assert!(desk
            .click(CallAction::Answer, id, Some(false), true, later)
            .is_some());
    }

    #[test]
    fn answer_for_another_call_never_presses_it() {
        let t0 = Instant::now();
        let (desk, id) = ringing(t0);
        assert_eq!(
            desk.click(CallAction::Answer, id + 1, Some(false), true, t0 + LATER),
            None
        );
        assert_eq!(
            desk.click(CallAction::Answer, id, Some(false), true, t0 + LATER)
                .map(|p| p.id),
            Some(id)
        );
    }

    #[test]
    fn later_banner_never_replaces_ringing_call() {
        let t0 = Instant::now();
        let (desk, id) = ringing(t0);
        // Another app or caller while the first call rings unanswered: ignored.
        assert!(desk.ring(call("Koffi"), "b".into(), t0 + LATER).is_none());
        let mut other = call("Awa");
        other.app = "WhatsApp".into();
        other.token = Some(BannerToken(99));
        assert!(desk.ring(other, "b".into(), t0 + LATER).is_none());
        // Voice and click still answer call A, with call A's controls.
        let at = t0 + Duration::from_secs(1);
        let Some(Routed::Press(p)) =
            desk.voice(&said("décroche", at), Some(false), |_| true, at + LATER)
        else {
            panic!("answered");
        };
        assert_eq!((p.id, p.token), (id, BannerToken(7)));
    }

    #[test]
    fn voice_needs_the_card_shown() {
        let t0 = Instant::now();
        let desk = CallDesk::default();
        let id = desk.ring(call("Awa"), "b".into(), t0).unwrap().id;
        desk.allow_voice(id, true);
        let at = t0 + Duration::from_secs(1);
        assert!(!desk.voice_open(id, at));
        assert_eq!(
            desk.voice(&said("décroche", at), Some(false), |_| true, at + LATER),
            Some(Routed::Dropped)
        );
    }

    #[test]
    fn ring_debug_holds_no_name() {
        let r = Ring {
            id: 1,
            app: "FaceTime".into(),
            caller: Some("Awa".into()),
            bundle: "b".into(),
        };
        assert!(!format!("{r:?}").contains("Awa"));
    }
}
