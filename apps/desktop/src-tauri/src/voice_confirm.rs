//! The owner's spoken « Ifa, oui » / « Ifa, non » on a card (step 5 Task 9).
//!
//! Only a command the voice engine accepted (wake word and voiceprint, step 2) can answer, and
//! only with a short closed phrase: « oui » inside a longer command never approves. The core
//! answers the card itself, through the same path as a click, when exactly one card is open,
//! the core marked it voice-eligible (a whole send card, never financial: see
//! `CoreApi::on_agent_event`), it was shown for the click's minimum time before the owner
//! started speaking, no card opened or closed since, and, for an approval, no synthetic input
//! is posted now nor within 1 s.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::core_api::CoreApi;
use crate::protected::MIN_APPROVE_DELAY;

/// A command heard in the owner's verified voice.
///
/// Built only from the voice engine's accepted utterance; no other code can make one:
///
/// ```compile_fail
/// let _ = ifa_desktop_lib::voice_confirm::VerifiedUtterance::from_engine("oui", None);
/// ```
///
/// ```compile_fail
/// let _ = ifa_desktop_lib::voice_confirm::VerifiedUtterance {
///     text: "oui".into(),
///     started: None,
/// };
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedUtterance {
    text: String,
    /// Earliest instant the owner may have started saying it (`None`: unknown, never an
    /// approval).
    started: Option<Instant>,
    /// When the engine captured its last frame (`None`: unknown, never an approval).
    heard: Option<Instant>,
}

/// The engine handed the answer over this long after capturing its audio: it lags behind the
/// microphone (queued frames), and the answer is not taken. Owner session: calibrate on the
/// slowest machine (voiceprint and transcription run in between).
pub(crate) const MAX_ENGINE_LAG: Duration = Duration::from_secs(3);

impl VerifiedUtterance {
    /// Only for `voice.rs`'s `VoiceEvent::Utterance` arm: `spoken`, the capture span of the
    /// audio that carried the command, from the engine's sample clock.
    pub(crate) fn from_engine(text: &str, spoken: Option<ifa_voice::Spoken>) -> Self {
        Self {
            text: text.to_string(),
            started: spoken.map(|s| s.start),
            heard: spoken.map(|s| s.end),
        }
    }

    /// What was said (wake word removed).
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// When the owner may have started saying it, and when the engine captured its end.
    pub(crate) fn span(&self) -> (Option<Instant>, Option<Instant>) {
        (self.started, self.heard)
    }

    #[cfg(test)]
    pub(crate) fn started(text: &str, started: Option<Instant>) -> Self {
        Self {
            text: text.to_string(),
            started,
            heard: started,
        }
    }

    #[cfg(test)]
    pub(crate) fn started_at(&self) -> Option<Instant> {
        self.started
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceAnswer {
    Approve,
    Refuse,
}

const APPROVE: [&str; 7] = [
    "oui",
    "oui envoie",
    "envoie",
    "envoie-le",
    "vas-y",
    "confirme",
    "c'est bon",
];
const REFUSE: [&str; 4] = ["non", "annule", "n'envoie pas", "stop"];

/// The answer `text` is, when it is exactly one of the closed phrases (case, accents' case,
/// spaces, curly apostrophes and final punctuation aside); anything else is a command.
pub fn voice_answer(text: &str) -> Option<VoiceAnswer> {
    let folded = text
        .trim()
        .trim_end_matches(['.', '!', '?', ',', '…'])
        .replace('’', "'")
        .to_lowercase();
    let folded = folded.split_whitespace().collect::<Vec<_>>().join(" ");
    if APPROVE.contains(&folded.as_str()) {
        Some(VoiceAnswer::Approve)
    } else if REFUSE.contains(&folded.as_str()) {
        Some(VoiceAnswer::Refuse)
    } else {
        None
    }
}

/// What the core did with a spoken answer.
#[derive(Debug, PartialEq)]
pub enum Routed {
    /// `agent.confirm` params for the brain (`via: 'voice'`).
    Answered(Value),
    /// Heard as an answer but not taken (several cards, click-only card, too soon, synthetic
    /// input): the card stays for a click, and the phrase is not a command.
    Dropped,
}

/// `None`: not an answer, or no card open (the utterance goes to the brain as a turn). Dropped
/// while one of the core's own cards (grant, code request) is open.
pub fn route(u: &VerifiedUtterance, core: &CoreApi, now: Instant) -> Option<Routed> {
    let answer = voice_answer(&u.text)?;
    // A grant card or a code request open too: « oui » could be meant for it.
    if core.screen().core_card_open() {
        return Some(Routed::Dropped);
    }
    let open = core.confirms().open(now);
    let [(request_id, shown, voice_ok)] = open.as_slice() else {
        return (!open.is_empty()).then_some(Routed::Dropped);
    };
    let approved = answer == VoiceAnswer::Approve;
    let min = if approved {
        MIN_APPROVE_DELAY
    } else {
        Duration::ZERO
    };
    let (Some(started), Some(heard)) = (u.started, u.heard) else {
        return Some(Routed::Dropped);
    };
    // The card was on screen before the owner started speaking, as long as for a click, and
    // no card opened, closed or was replaced while they spoke; the engine keeps up with the
    // microphone; an approval was not spoken during Ifa's synthetic input or 1 s after it.
    if !voice_ok
        || !core.voice_confirm_enabled()
        || started <= *shown + min
        || core.confirms().changed_since(started)
        || now.saturating_duration_since(heard) > MAX_ENGINE_LAG
        || (approved && !core.screen().input_quiet(started))
    {
        return Some(Routed::Dropped);
    }
    // The synthetic-input guard (now + 1 s) is checked there, as for a click.
    Some(match core.answer_confirm_voice(request_id, approved, now) {
        Ok(params) => Routed::Answered(params),
        Err(_) => Routed::Dropped,
    })
}

/// The hub's utterance: only a verified one can answer a card (an unverified short answer
/// goes to the brain, for the pending reminder only).
pub fn route_utterance(
    u: &crate::voice::Utterance,
    core: &CoreApi,
    now: Instant,
) -> Option<Routed> {
    u.verified.as_ref().and_then(|v| route(v, core, now))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::approvals::Kind;
    use crate::brain::InboundHandler;
    use crate::screen_api::tests::{harness, node_id, press, set_doc_value, Harness};
    use crate::screen_api::{act_digest, InputGuard};

    /// The core's card for `action` (`declared`: the brain's declared risk); `Instant` taken
    /// just after it is shown.
    fn card(
        h: &Harness,
        id: &str,
        obs: &Value,
        action: &Value,
        declared: Option<&str>,
    ) -> (Value, Instant) {
        let mut params = json!({ "snapshotId": obs["snapshotId"], "action": action });
        if let Some(risk) = declared {
            params["declaredRisk"] = json!(risk);
        }
        h.api.notify(
            "agent.event",
            json!({ "kind": "confirm", "turnId": "t1", "requestId": id, "tool": "computer_use",
                "summary": "texte du cerveau", "risk": "read", "untrusted": true, "expiresAt": 0,
                "action": { "tool": "screen.act", "params": params } }),
        );
        let shown = Instant::now();
        let ev =
            h.ui.lock()
                .unwrap()
                .iter()
                .rev()
                .find(|e| e["requestId"] == id)
                .unwrap()
                .clone();
        (ev, shown)
    }

    fn close(h: &Harness, id: &str) {
        h.api.notify(
            "agent.event",
            json!({ "kind": "confirm_closed", "turnId": "t1", "requestId": id }),
        );
    }

    /// A WhatsApp-like chat with « J'arrive » in the field: its « Envoyer » card is whole.
    async fn chat(h: &Harness) -> (String, Value) {
        h.api.set_voice_confirm(true);
        h.screen.add_chat("Awa Zinsou");
        let session = h.start().await;
        set_doc_value(h, Some("J'arrive"));
        let obs = h.observe(&session).await;
        (session, obs)
    }

    /// `text` that the owner started saying at `at`.
    fn said(text: &str, at: Instant) -> VerifiedUtterance {
        VerifiedUtterance::started(text, Some(at))
    }

    const LATER: Duration = Duration::from_secs(1);

    #[test]
    fn answers_are_a_closed_set() {
        for t in [
            "oui",
            "Oui.",
            " OUI ! ",
            "envoie-le",
            "vas-y",
            "c’est bon",
            "Oui  envoie",
        ] {
            assert_eq!(voice_answer(t), Some(VoiceAnswer::Approve), "{t}");
        }
        for t in ["non", "Annule.", "n'envoie pas", "stop"] {
            assert_eq!(voice_answer(t), Some(VoiceAnswer::Refuse), "{t}");
        }
        for t in [
            "",
            "oui envoie-le à Koffi",
            "ouais",
            "non mais oui",
            "envoie un message à Awa",
            "oui oui",
        ] {
            assert_eq!(voice_answer(t), None, "{t}");
        }
    }

    #[tokio::test]
    async fn voice_yes_approves_eligible_send() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let send = press(node_id(&obs, "Envoyer"));
        let (ev, shown) = card(&h, "r1", &obs, &send, None);
        assert_eq!(ev["voice"], true, "{ev}");
        let at = shown + LATER;
        let Some(Routed::Answered(params)) = route(&said("Oui", at), &h.api, at) else {
            panic!("not answered");
        };
        assert_eq!(params["requestId"], "r1");
        assert_eq!(params["approved"], true);
        assert_eq!(params["via"], "voice");
        let action: ifa_screen::ScreenAction = serde_json::from_value(send).unwrap();
        let digest = act_digest(obs["snapshotId"].as_str().unwrap(), &action);
        let token = params["approval"].as_str().unwrap();
        assert_eq!(h.api.consume_approval(token, digest), Some(Kind::Voice));
        // The card is answered: nothing open any more, a second « oui » goes to the brain.
        assert!(h.api.confirms().open(at).is_empty());
        assert_eq!(route(&said("oui", at), &h.api, at), None);
    }

    #[tokio::test]
    async fn voice_no_refuses() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let (_, shown) = card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        // A refusal needs no minimum display time, but must follow the card.
        let at = shown + Duration::from_millis(10);
        let routed = route(&said("n’envoie pas", at), &h.api, at);
        assert_eq!(
            routed,
            Some(Routed::Answered(
                json!({ "requestId": "r1", "approved": false, "via": "voice" })
            ))
        );
    }

    #[tokio::test]
    async fn other_text_goes_to_brain() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let (_, shown) = card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        let at = shown + LATER;
        for text in ["oui envoie-le à Koffi", "quelle heure est-il ?"] {
            assert_eq!(route(&said(text, at), &h.api, at), None, "{text}");
        }
        assert_eq!(h.api.confirms().open(at).len(), 1);
    }

    #[tokio::test]
    async fn voice_yes_refused_during_synthetic_input_and_tail() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let (_, shown) = card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        let guard = InputGuard::begin(&h.api.screen().shared);
        let at = shown + LATER;
        assert_eq!(route(&said("oui", at), &h.api, at), Some(Routed::Dropped));
        drop(guard);
        let end = Instant::now();
        let at = end + Duration::from_millis(900);
        assert_eq!(route(&said("oui", at), &h.api, at), Some(Routed::Dropped));
        assert_eq!(h.api.confirms().open(at).len(), 1, "the card stays");
        let at = end + Duration::from_millis(1_100);
        assert!(matches!(
            route(&said("oui", at), &h.api, at),
            Some(Routed::Answered(_))
        ));
    }

    #[tokio::test]
    async fn voice_never_approves_financial_delete_or_credential() {
        let h = harness();
        let (session, obs) = chat(&h).await;
        let send = press(node_id(&obs, "Envoyer"));
        // A send the brain declares financial: Touch ID stays required.
        let (ev, shown) = card(&h, "r1", &obs, &send, Some("financial"));
        assert_eq!(ev["voice"], false, "{ev}");
        let at = shown + LATER;
        assert_eq!(route(&said("oui", at), &h.api, at), Some(Routed::Dropped));
        close(&h, "r1");
        // Deletion, grant, report, payment: not a send.
        for (i, label) in ["Supprimer", "Autoriser", "Signaler", "Payer"]
            .iter()
            .enumerate()
        {
            h.relabel_send(label);
            let id = format!("d{i}");
            let obs = h.observe(&session).await;
            let (ev, shown) = card(&h, &id, &obs, &press(node_id(&obs, label)), None);
            assert_eq!(ev["voice"], false, "{label}: {ev}");
            let at = shown + LATER;
            assert_eq!(
                route(&said("oui", at), &h.api, at),
                Some(Routed::Dropped),
                "{label}"
            );
            close(&h, &id);
        }
        // Brain-written cards (credential, suspicious-content pause, computer_use start).
        for tool in ["screen_credential", "computer_use"] {
            h.api.notify(
                "agent.event",
                json!({ "kind": "confirm", "turnId": "t1", "requestId": tool, "tool": tool,
                    "summary": "Ifa veut…", "risk": "external", "untrusted": false, "expiresAt": 0 }),
            );
            let at = Instant::now() + LATER;
            assert_eq!(
                route(&said("oui", at), &h.api, at),
                Some(Routed::Dropped),
                "{tool}"
            );
            assert!(h.api.answer_confirm_voice(tool, true, at).is_err());
            close(&h, tool);
        }
    }

    #[tokio::test]
    async fn voice_yes_too_fast_or_before_card() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let before = Instant::now();
        let (_, shown) = card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        let now = shown + LATER;
        // Said before the card, or under the click's minimum time after it: the card stays.
        for at in [before, shown + Duration::from_millis(300)] {
            assert_eq!(route(&said("oui", at), &h.api, now), Some(Routed::Dropped));
            assert_eq!(
                route(&said("non", before), &h.api, now),
                Some(Routed::Dropped)
            );
        }
        assert_eq!(h.api.confirms().open(now).len(), 1);
        assert!(matches!(
            route(&said("oui", now), &h.api, now),
            Some(Routed::Answered(_))
        ));
    }

    #[tokio::test]
    async fn voice_dropped_while_a_core_card_is_open() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let (_, shown) = card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        let at = shown + LATER;
        let screen = h.api.screen();
        // A grant card, then a code request, open beside the send card.
        let (tx, _rx) = tokio::sync::oneshot::channel();
        crate::screen_api::lock(&screen.grant_requests).insert("g1".into(), (Instant::now(), tx));
        assert_eq!(route(&said("oui", at), &h.api, at), Some(Routed::Dropped));
        crate::screen_api::lock(&screen.grant_requests).clear();
        let (tx, _rx) = tokio::sync::oneshot::channel();
        crate::screen_api::lock(&screen.fills).insert("f1".into(), ("s".into(), tx));
        assert_eq!(route(&said("non", at), &h.api, at), Some(Routed::Dropped));
        crate::screen_api::lock(&screen.fills).clear();
        assert_eq!(h.api.confirms().open(at).len(), 1, "the card stays");
        assert!(matches!(
            route(&said("oui", at), &h.api, at),
            Some(Routed::Answered(_))
        ));
    }

    #[tokio::test]
    async fn voice_yes_ambiguous_with_two_cards() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let send = press(node_id(&obs, "Envoyer"));
        card(&h, "r1", &obs, &send, None);
        let (_, shown) = card(&h, "r2", &obs, &send, None);
        let at = shown + LATER;
        assert_eq!(route(&said("oui", at), &h.api, at), Some(Routed::Dropped));
        assert_eq!(route(&said("non", at), &h.api, at), Some(Routed::Dropped));
        assert_eq!(h.api.confirms().open(at).len(), 2);
    }

    #[tokio::test]
    async fn voice_confirm_setting_off_click_only() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let send = press(node_id(&obs, "Envoyer"));
        // A fresh core refuses voice until the stored setting is read as on.
        h.api.set_voice_confirm(false);
        let (ev, shown) = card(&h, "r1", &obs, &send, None);
        assert_eq!(ev["voice"], false);
        let at = shown + LATER;
        assert_eq!(route(&said("oui", at), &h.api, at), Some(Routed::Dropped));
        close(&h, "r1");
        // Switched off while an eligible card is open: refused too.
        h.api.set_voice_confirm(true);
        let (ev, shown) = card(&h, "r2", &obs, &send, None);
        assert_eq!(ev["voice"], true);
        h.api.set_voice_confirm(false);
        let at = shown + LATER;
        assert_eq!(route(&said("oui", at), &h.api, at), Some(Routed::Dropped));
        assert!(h.api.answer_confirm_voice("r2", true, at).is_err());
        assert_eq!(h.api.confirms().open(at).len(), 1);
    }

    #[tokio::test]
    async fn fresh_core_has_voice_approvals_off() {
        let h = harness();
        assert!(!h.api.voice_confirm_enabled());
    }

    /// The core's answer path checks the card itself: a caller that skips `route` still
    /// cannot approve a click-only card by voice.
    #[tokio::test]
    async fn voice_answer_refused_for_click_only_card_without_route() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        // Field not verifiable: click-only.
        set_doc_value(&h, None);
        let (ev, shown) = card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        assert_eq!(ev["voice"], false);
        let at = shown + LATER;
        assert!(h.api.answer_confirm_voice("r1", true, at).is_err());
        assert!(h.api.answer_confirm_voice("r1", false, at).is_err());
        assert_eq!(
            h.api.confirms().open(at).len(),
            1,
            "the card stays for a click"
        );
        assert_eq!(
            h.api.answer_confirm_at("r1", false, at).unwrap()["approved"],
            false
        );
    }

    /// A « oui » begun for one card never answers another: the card must be on screen before
    /// the owner starts speaking, and no card may open or close while they speak.
    #[tokio::test]
    async fn voice_yes_refused_when_cards_change_while_speaking() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let send = press(node_id(&obs, "Envoyer"));
        card(&h, "a", &obs, &send, None);
        // Started before card B was shown: B is not answered.
        close(&h, "a");
        let started = Instant::now();
        let (_, shown_b) = card(&h, "b", &obs, &send, None);
        let now = shown_b + LATER;
        assert_eq!(
            route(&said("oui", started), &h.api, now),
            Some(Routed::Dropped)
        );
        close(&h, "b");
        // Card A on screen long enough; while the owner speaks, card C opens and closes.
        let (_, shown) = card(&h, "a2", &obs, &send, None);
        tokio::time::sleep(MIN_APPROVE_DELAY + Duration::from_millis(50)).await;
        let started = Instant::now();
        card(&h, "c", &obs, &send, None);
        close(&h, "c");
        let now = Instant::now() + Duration::from_millis(10);
        assert!(started > shown + MIN_APPROVE_DELAY);
        assert_eq!(
            route(&said("oui", started), &h.api, now),
            Some(Routed::Dropped)
        );
        assert_eq!(
            route(&said("non", started), &h.api, now),
            Some(Routed::Dropped)
        );
        // Speech that starts after the change answers the card.
        let later = now + Duration::from_millis(10);
        assert!(matches!(
            route(&said("oui", later), &h.api, later),
            Some(Routed::Answered(_))
        ));
    }

    #[test]
    fn speech_start_comes_from_the_audio_clock() {
        let u = VerifiedUtterance::from_engine("oui", None);
        assert_eq!(u.started_at(), None);
        let t = Instant::now() + Duration::from_secs(5);
        let spoken = ifa_voice::Spoken {
            start: t,
            end: t + Duration::from_millis(600),
        };
        let u = VerifiedUtterance::from_engine("oui", Some(spoken));
        assert_eq!(u.started_at(), Some(t));
    }

    #[tokio::test]
    async fn voice_answer_dropped_while_the_engine_lags() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let (_, shown) = card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        let start = shown + LATER;
        let u = |end: Instant| {
            VerifiedUtterance::from_engine("oui", Some(ifa_voice::Spoken { start, end }))
        };
        let heard = start + Duration::from_millis(500);
        // Handed over long after its audio was captured: not taken, the card stays.
        let late = heard + MAX_ENGINE_LAG + Duration::from_millis(1);
        assert_eq!(route(&u(heard), &h.api, late), Some(Routed::Dropped));
        assert!(matches!(
            route(&u(heard), &h.api, heard + Duration::from_millis(100)),
            Some(Routed::Answered(_))
        ));
    }

    #[tokio::test]
    async fn approval_spoken_during_synthetic_input_dropped_even_when_handled_later() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let (_, shown) = card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        let started = shown + LATER;
        // Ifa's input ended while the owner spoke; the answer reaches the core after the tail.
        let input_end = started + Duration::from_millis(200);
        *crate::screen_api::lock(&h.api.screen().shared.input) = (0, Some(input_end));
        let now = input_end + Duration::from_secs(2);
        assert_eq!(
            route(&said("oui", started), &h.api, now),
            Some(Routed::Dropped)
        );
        // « non » still goes through.
        assert!(matches!(
            route(&said("non", started), &h.api, now),
            Some(Routed::Answered(_))
        ));
    }

    #[tokio::test]
    async fn unverified_answer_never_approves_card() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        let (_, shown) = card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        let at = shown + LATER;
        // What the hub makes of the engine's `UnverifiedAnswer`: no verified utterance.
        let u = crate::voice::Utterance {
            text: "oui".into(),
            lang: "fr".into(),
            at: 0,
            verified: None,
            unverified: true,
        };
        // Not taken by the core: it goes to the brain (the reminder), the card stays.
        assert_eq!(route_utterance(&u, &h.api, at), None);
        assert_eq!(h.api.confirms().open(at).len(), 1);
        // The same words verified would have answered it.
        let verified = crate::voice::Utterance {
            verified: Some(said("oui", at)),
            unverified: false,
            ..u
        };
        assert!(matches!(
            route_utterance(&verified, &h.api, at),
            Some(Routed::Answered(_))
        ));
    }

    #[tokio::test]
    async fn voice_answer_without_speech_start_is_dropped() {
        let h = harness();
        let (_, obs) = chat(&h).await;
        card(&h, "r1", &obs, &press(node_id(&obs, "Envoyer")), None);
        let u = VerifiedUtterance::started("oui", None);
        assert_eq!(
            route(&u, &h.api, Instant::now() + LATER),
            Some(Routed::Dropped)
        );
    }
}
