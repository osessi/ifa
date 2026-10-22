//! Standing send grants, with the core's fakes: simulated screen, memory vault, Touch ID.

use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{json, Value};

use super::*;
use crate::brain::InboundHandler;
use crate::screen_api::tests::{
    act_params, harness, node_id, press, set_doc_value, type_in_doc, Harness,
};

const APP_KEY: &str = "org.exemple.editeur";

fn create_params(automation: &str, keys: &[&str], recipient: &str, text: &str) -> Value {
    json!({
        "automationId": automation,
        "app": { "name": "Éditeur", "keys": keys },
        "recipient": recipient,
        "text": text,
        "minGapMs": 86_400_000u64,
    })
}

/// The agent runs turn `t1` (a grant card belongs to a turn).
fn turn_running(h: &Harness) {
    h.api.notify(
        "agent.event",
        json!({ "kind": "state", "state": "acting", "turnId": "t1" }),
    );
}

/// `grants.create`; `click`: the owner's answer on the card (`None`: no card expected).
async fn create(h: &Harness, params: Value, click: Option<bool>) -> Result<Value, InboundError> {
    turn_running(h);
    h.ui.lock().unwrap().clear();
    let answer = async {
        if let Some(approved) = click {
            let ev = h.ui_event(|e| e["kind"] == "grant_request").await;
            let id = ev["requestId"].as_str().unwrap();
            let later = Instant::now() + Duration::from_secs(1);
            assert!(h.api.screen().answer_grant_at(id, approved, later).unwrap());
        }
    };
    let (r, ()) = tokio::join!(h.call("grants.create", params), answer);
    r
}

async fn grant_maman(h: &Harness) -> String {
    let r = create(
        h,
        create_params("a1", &[APP_KEY], "Maman", "Bonjour"),
        Some(true),
    )
    .await
    .unwrap();
    r["grantId"].as_str().unwrap().to_string()
}

fn vault_entry(h: &Harness, automation: &str) -> Option<Vec<u8>> {
    h.api
        .screen()
        .vault
        .as_ref()
        .unwrap()
        .get(&send_grant_entry(automation).unwrap())
        .unwrap()
}

/// A session of automation `a1`'s run `run`, in the automation's own turn (the owner away).
async fn start_run(h: &Harness, automation: &str, run: &str) -> (String, bool) {
    h.api.notify(
        "agent.event",
        json!({ "kind": "done", "turnId": "t1", "text": "ok" }),
    );
    h.api
        .set_idle_source(Arc::new(crate::core_api::tests::Idle(Some(600.0))));
    h.api.notify(
        "agent.background",
        json!({ "turnId": "auto-1", "active": true }),
    );
    let r = h
        .call(
            "screen.session.start",
            json!({ "turnId": "auto-1", "automation": { "automationId": automation, "runId": run } }),
        )
        .await
        .unwrap();
    (
        r["sessionId"].as_str().unwrap().to_string(),
        r["standingGrant"].as_bool().unwrap(),
    )
}

/// Ifa types `text` in the chat (the field then holds it) and observes.
async fn typed(h: &Harness, session: &str, text: &str) -> Value {
    type_in_doc(h, session, text).await;
    set_doc_value(h, Some(text));
    h.observe(session).await
}

async fn standing(
    h: &Harness,
    session: &str,
    obs: &Value,
    action: &Value,
    run: &str,
    tainted: bool,
) -> Value {
    h.call(
        "grants.standing",
        json!({
            "sessionId": session,
            "snapshotId": obs["snapshotId"],
            "action": action,
            "automationId": "a1",
            "runId": run,
            "tainted": tainted,
        }),
    )
    .await
    .unwrap()
}

fn refusal(v: &Value) -> &str {
    assert_eq!(v["approved"], false, "{v}");
    v["reason"].as_str().unwrap()
}

/// Chat « Maman », a grant for « Bonjour » to her, a session of run `r1` with « Bonjour » typed.
async fn chat_ready(h: &Harness) -> (String, Value) {
    h.screen.add_chat("Maman");
    grant_maman(h).await;
    let (session, standing) = start_run(h, "a1", "r1").await;
    assert!(standing);
    let obs = typed(h, &session, "Bonjour").await;
    (session, obs)
}

#[tokio::test]
async fn create_needs_click_then_touch_id() {
    let h = harness();
    // The owner refuses the card: nothing asked, nothing stored.
    let err = create(
        &h,
        create_params("a1", &[APP_KEY], "Maman", "Bonjour"),
        Some(false),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, GRANT_REFUSED);
    assert!(h.bio.reasons.lock().unwrap().is_empty());
    // Click, then Touch ID refused: nothing stored.
    h.bio.accept.store(false, Ordering::SeqCst);
    let err = create(
        &h,
        create_params("a1", &[APP_KEY], "Maman", "Bonjour"),
        Some(true),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, GRANT_REFUSED);
    assert_eq!(h.bio.reasons.lock().unwrap().len(), 1);
    assert!(vault_entry(&h, "a1").is_none());
    assert_eq!(h.api.screen().send_grants(), Some(vec![]));
    // A click too soon after the card is refused and the card stays.
    turn_running(&h);
    h.ui.lock().unwrap().clear();
    h.bio.accept.store(true, Ordering::SeqCst);
    let call = h.call(
        "grants.create",
        create_params("a1", &[APP_KEY], "Maman", "Bonjour"),
    );
    let answer = async {
        let ev = h.ui_event(|e| e["kind"] == "grant_request").await;
        let id = ev["requestId"].as_str().unwrap();
        let screen = h.api.screen();
        assert!(screen.answer_grant_at(id, true, Instant::now()).is_err());
        screen
            .answer_grant_at(id, true, Instant::now() + Duration::from_secs(1))
            .unwrap();
    };
    let (r, ()) = tokio::join!(call, answer);
    assert!(r.unwrap()["grantId"].is_string());
    assert!(vault_entry(&h, "a1").is_some());
    // Without a running turn there is no bubble to ask in.
    let h = harness();
    let err = h
        .call(
            "grants.create",
            create_params("a1", &[APP_KEY], "Maman", "Bonjour"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, GRANT_REFUSED);
}

#[tokio::test]
async fn card_written_by_core_shows_app_recipient_text() {
    let h = harness();
    turn_running(&h);
    let call = h.call(
        "grants.create",
        create_params("a1", &[APP_KEY], "Maman", "Bonjour"),
    );
    let answer = async {
        let ev = h.ui_event(|e| e["kind"] == "grant_request").await;
        assert_eq!(ev["turnId"], "t1");
        let text = ev["text"].as_str().unwrap();
        assert_eq!(
            text,
            "Envoyer automatiquement « Bonjour » à Maman dans Éditeur (org.exemple.editeur), à \
             chaque exécution de cette automatisation. Le destinataire est reconnu à son nom affiché ou à son \
             adresse. Les autres envois resteront à confirmer."
        );
        h.api
            .screen()
            .answer_grant_at(
                ev["requestId"].as_str().unwrap(),
                true,
                Instant::now() + Duration::from_secs(1),
            )
            .unwrap();
    };
    let (r, ()) = tokio::join!(call, answer);
    r.unwrap();
    assert_eq!(
        h.bio.reasons.lock().unwrap().as_slice(),
        ["autoriser l'envoi automatique de « Bonjour » à Maman dans Éditeur (org.exemple.editeur)"]
    );
    assert!(h
        .ui
        .lock()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "grant_closed"));
    // The brain cannot show (or close) a grant card itself.
    h.ui.lock().unwrap().clear();
    h.api.notify(
        "agent.event",
        json!({ "kind": "grant_request", "turnId": "t1", "requestId": "x", "text": "faux" }),
    );
    assert!(h.ui.lock().unwrap().is_empty());
}

#[tokio::test]
async fn create_refuses_name_not_matching_keys() {
    let h = harness();
    // The brain names another app than the one the key resolves to: no card, no Touch ID.
    let mut params = create_params("a1", &[APP_KEY], "Maman", "Bonjour");
    params["app"]["name"] = json!("WhatsApp");
    let err = create(&h, params, None).await.unwrap_err();
    assert_eq!(err.code, GRANT_REFUSED);
    assert!(h
        .ui
        .lock()
        .unwrap()
        .iter()
        .all(|e| e["kind"] != "grant_request"));
    assert!(h.bio.reasons.lock().unwrap().is_empty());
    assert_eq!(h.api.screen().send_grants(), Some(vec![]));
}

#[tokio::test]
async fn card_lists_every_key() {
    let h = harness();
    turn_running(&h);
    // One catalog app: its installed bundle, its other bundle and its web host.
    let mut params = create_params(
        "a1",
        &[
            "net.whatsapp.WhatsApp",
            "desktop.WhatsApp",
            "web.whatsapp.com",
        ],
        "Maman",
        "Bonjour",
    );
    params["app"]["name"] = json!("WhatsApp");
    let every_key = "desktop.whatsapp, WhatsApp (net.whatsapp.whatsapp), web.whatsapp.com";
    let call = h.call("grants.create", params);
    let answer = async {
        let ev = h.ui_event(|e| e["kind"] == "grant_request").await;
        let text = ev["text"].as_str().unwrap();
        assert!(
            text.contains(&format!("dans {every_key}, à chaque")),
            "{ev}"
        );
        h.api
            .screen()
            .answer_grant_at(
                ev["requestId"].as_str().unwrap(),
                true,
                Instant::now() + Duration::from_secs(1),
            )
            .unwrap();
    };
    let (r, ()) = tokio::join!(call, answer);
    r.unwrap();
    assert_eq!(
        h.bio.reasons.lock().unwrap().as_slice(),
        [format!(
            "autoriser l'envoi automatique de « Bonjour » à Maman dans {every_key}"
        )]
    );
    // The core's own label, every key in it, is stored and listed; never the brain's word.
    assert_eq!(h.api.screen().send_grants().unwrap()[0].app_name, every_key);
    // Hosts only: the hosts are the label.
    let h = harness();
    let mut params = create_params("a1", &["mail.exemple.test"], "Maman", "Bonjour");
    params["app"]["name"] = json!("Courrier");
    create(&h, params, Some(true)).await.unwrap();
    assert_eq!(
        h.api.screen().send_grants().unwrap()[0].app_name,
        "mail.exemple.test"
    );
}

#[tokio::test]
async fn create_refuses_keys_of_different_apps() {
    let h = harness();
    // Several keys only for one catalog app (its bundles and hosts): never an app plus a site,
    // nor two apps.
    for keys in [
        &[APP_KEY, "chat.exemple.test"][..],
        &[APP_KEY, "org.exemple.autre"][..],
        &["net.whatsapp.WhatsApp", "chat.exemple.test"][..],
    ] {
        let err = create(&h, create_params("a1", keys, "Maman", "Bonjour"), None)
            .await
            .unwrap_err();
        assert_eq!(err.code, GRANT_REFUSED, "{keys:?}");
        let shown =
            h.ui.lock()
                .unwrap()
                .iter()
                .any(|e| e["kind"] == "grant_request");
        assert!(!shown, "{keys:?}: refused before any card");
    }
}

#[test]
fn grant_host_keys_match_exactly() {
    let app = AppInfo {
        pid: 1,
        bundle_id: Some("com.apple.Safari".into()),
        name: "Safari".into(),
    };
    let keys = vec!["web.whatsapp.com".to_string()];
    let page = |u: &str| WebUrl::Url(u.into());
    assert!(key_matches(&keys, &app, &page("https://web.whatsapp.com/")));
    for other in [
        "https://x.web.whatsapp.com/",
        "https://whatsapp.com/",
        "https://web.whatsapp.com.example.com/",
    ] {
        assert!(!key_matches(&keys, &app, &page(other)), "{other}");
    }
}

#[tokio::test]
async fn create_refuses_code_like_text_denied_app_and_account_host() {
    let h = harness();
    let refused_create =
        |keys: &'static [&'static str], recipient: &'static str, text: &'static str| {
            let h = &h;
            async move {
                create(h, create_params("a1", keys, recipient, text), None)
                    .await
                    .unwrap_err()
                    .code
            }
        };
    for (keys, recipient, text) in [
        (&[APP_KEY][..], "Maman", "Votre code : 4829 13"),
        (&[APP_KEY][..], "Maman", "482913"),
        (&["com.google.chrome"][..], "Maman", "Bonjour"),
        (&["com.1password.1password"][..], "Maman", "Bonjour"),
        (&["app.ifa.desktop"][..], "Maman", "Bonjour"),
        (&["myaccount.google.com"][..], "Maman", "Bonjour"),
        (&["accounts.google.com"][..], "Maman", "Bonjour"),
        // Shown whole or not at all: a line break (Enter) or an invisible character.
        (&[APP_KEY][..], "Maman", "Bonjour\nMaman"),
        (&[APP_KEY][..], "Maman", "Bon\u{200B}jour"),
    ] {
        assert_eq!(
            refused_create(keys, recipient, text).await,
            GRANT_REFUSED,
            "{keys:?} {text:?}"
        );
    }
    // Malformed requests.
    for params in [
        create_params("a 1", &[APP_KEY], "Maman", "Bonjour"),
        create_params("a1", &[], "Maman", "Bonjour"),
        create_params("a1", &[APP_KEY], "❤️", "Bonjour"),
        create_params("a1", &[APP_KEY], "a@b", "Bonjour"),
        create_params("a1", &[APP_KEY], "Maman", "   "),
        json!({ "automationId": "a1", "app": { "name": "X", "keys": [APP_KEY] },
                "recipient": "Maman", "text": "Bonjour", "minGapMs": 60_000 }),
    ] {
        assert_eq!(create(&h, params, None).await.unwrap_err().code, -32602);
    }
    // A denied site of the owner.
    let h = harness();
    h.api
        .screen()
        .save_denied_sites(vec!["chat.example.com".into()])
        .await
        .unwrap();
    let err = create(
        &h,
        create_params("a1", &["web.chat.example.com"], "Maman", "Bonjour"),
        None,
    )
    .await;
    assert_eq!(err.unwrap_err().code, GRANT_REFUSED);
    assert!(h.bio.reasons.lock().unwrap().is_empty());
}

#[tokio::test]
async fn vault_holds_digest_not_text() {
    let h = harness();
    create(
        &h,
        create_params("a1", &[APP_KEY], "Maman Koffi", "Bonjour tout le monde"),
        Some(true),
    )
    .await
    .unwrap();
    let stored = String::from_utf8(vault_entry(&h, "a1").unwrap()).unwrap();
    let index = std::fs::read_to_string(h._dir.path().join(FILE_NAME)).unwrap();
    for text in [&stored, &index] {
        for secret in ["Bonjour", "bonjour", "Maman", "maman", "Koffi", "koffi"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }
    assert!(stored.contains("recipientDigest") && stored.contains(APP_KEY));
    assert!(index.contains("Éditeur (org.exemple.editeur)") && index.contains("a1"));
}

#[tokio::test]
async fn standing_approves_exact_match() {
    let h = harness();
    let (session, obs) = chat_ready(&h).await;
    let send = press(node_id(&obs, "Envoyer"));
    let r = standing(&h, &session, &obs, &send, "r1", false).await;
    assert_eq!(r["approved"], true, "{r}");
    let token = r["token"].as_str().unwrap();
    // The token is a grant token for exactly this action: the send runs.
    let mut p = act_params(&session, &obs, &send);
    p["approval"] = json!(token);
    h.call("screen.act", p).await.unwrap();
    assert!(h.screen.ax.pressed().contains(&h.screen.refs.send));
    // Its last use is recorded.
    let stored: StoredGrant = serde_json::from_slice(&vault_entry(&h, "a1").unwrap()).unwrap();
    assert!(stored.last_used_at.is_some());
    // Enter in the field is a send too.
    let h = harness();
    let (session, obs) = chat_ready(&h).await;
    let enter = json!({ "kind": "key", "keys": "return" });
    let r = standing(&h, &session, &obs, &enter, "r1", false).await;
    assert_eq!(r["approved"], true, "{r}");
    let token = r["token"].as_str().unwrap();
    assert_eq!(
        h.api.consume_approval(
            token,
            act_digest(
                obs["snapshotId"].as_str().unwrap(),
                &serde_json::from_value(enter).unwrap()
            )
        ),
        Some(Kind::Grant)
    );
}

#[tokio::test]
async fn standing_refuses_other_text() {
    let h = harness();
    h.screen.add_chat("Maman");
    grant_maman(&h).await;
    let (session, _) = start_run(&h, "a1", "r1").await;
    let obs = typed(&h, &session, "Bonjour !").await;
    let r = standing(
        &h,
        &session,
        &obs,
        &press(node_id(&obs, "Envoyer")),
        "r1",
        false,
    )
    .await;
    assert_eq!(refusal(&r), "text");
    // The typed text is right but the field holds more (someone added to it).
    let h = harness();
    let (session, _) = chat_ready(&h).await;
    set_doc_value(&h, Some("Bonjour et viens vite"));
    let obs = h.observe(&session).await;
    let r = standing(
        &h,
        &session,
        &obs,
        &press(node_id(&obs, "Envoyer")),
        "r1",
        false,
    )
    .await;
    assert_eq!(refusal(&r), "text");
    // Typed twice: the log is not that one text.
    let h = harness();
    let (session, _) = chat_ready(&h).await;
    let obs = typed(&h, &session, "Bonjour").await;
    let r = standing(
        &h,
        &session,
        &obs,
        &press(node_id(&obs, "Envoyer")),
        "r1",
        false,
    )
    .await;
    assert_eq!(refusal(&r), "text");
    // Nothing typed by Ifa: the field's text is not the core's.
    let h = harness();
    h.screen.add_chat("Maman");
    grant_maman(&h).await;
    let (session, _) = start_run(&h, "a1", "r1").await;
    set_doc_value(&h, Some("Bonjour"));
    let obs = h.observe(&session).await;
    let r = standing(
        &h,
        &session,
        &obs,
        &press(node_id(&obs, "Envoyer")),
        "r1",
        false,
    )
    .await;
    assert_eq!(refusal(&r), "text");
}

#[tokio::test]
async fn standing_refuses_other_recipient() {
    for chat in ["Koffi", "Maman.", "maman"] {
        let h = harness();
        h.screen.add_chat(chat);
        grant_maman(&h).await;
        let (session, _) = start_run(&h, "a1", "r1").await;
        let obs = typed(&h, &session, "Bonjour").await;
        let r = standing(
            &h,
            &session,
            &obs,
            &press(node_id(&obs, "Envoyer")),
            "r1",
            false,
        )
        .await;
        assert_eq!(refusal(&r), "recipient", "{chat}");
    }
    // Another chat named « Maman » visible in the list: the two are not told apart.
    let h = harness();
    h.screen.add_chat("Maman");
    for y in [520.0, 600.0] {
        h.screen.ax.add(
            Some(h.screen.refs.window),
            ifa_screen::AxAttrs {
                role: "AXStaticText".into(),
                value: Some("Maman".into()),
                frame: Some(ifa_screen::Rect::new(700.0, y, 80.0, 20.0)),
                enabled: true,
                ..ifa_screen::AxAttrs::default()
            },
        );
    }
    grant_maman(&h).await;
    let (session, _) = start_run(&h, "a1", "r1").await;
    let obs = typed(&h, &session, "Bonjour").await;
    let r = standing(
        &h,
        &session,
        &obs,
        &press(node_id(&obs, "Envoyer")),
        "r1",
        false,
    )
    .await;
    assert_eq!(refusal(&r), "recipient");
    // No chat header nor recipient field: unreadable.
    let h = harness();
    grant_maman(&h).await;
    let (session, _) = start_run(&h, "a1", "r1").await;
    let obs = typed(&h, &session, "Bonjour").await;
    let r = standing(
        &h,
        &session,
        &obs,
        &press(node_id(&obs, "Envoyer")),
        "r1",
        false,
    )
    .await;
    assert_eq!(refusal(&r), "unreadable");
}

#[tokio::test]
async fn standing_refuses_other_app() {
    let h = harness();
    h.screen.add_chat("Maman");
    create(
        &h,
        create_params("a1", &["org.exemple.autre"], "Maman", "Bonjour"),
        Some(true),
    )
    .await
    .unwrap();
    let (session, _) = start_run(&h, "a1", "r1").await;
    let obs = h.observe(&session).await;
    let r = standing(
        &h,
        &session,
        &obs,
        &press(node_id(&obs, "Envoyer")),
        "r1",
        false,
    )
    .await;
    assert_eq!(refusal(&r), "app");
}

#[tokio::test]
async fn standing_refuses_financial_delete_credential_post() {
    for label in ["Payer", "Supprimer", "Publier", "Autoriser"] {
        let h = harness();
        let (session, _) = chat_ready(&h).await;
        h.relabel_send(label);
        let obs = h.observe(&session).await;
        let r = standing(
            &h,
            &session,
            &obs,
            &press(node_id(&obs, label)),
            "r1",
            false,
        )
        .await;
        assert_eq!(refusal(&r), "risk", "{label}");
    }
    // Typing (or a credential fill, which is not an act at all) is never covered.
    let h = harness();
    let (session, obs) = chat_ready(&h).await;
    let doc = node_id(&obs, "Document");
    let typing =
        json!({ "kind": "type", "text": "Bonjour\n", "target": { "kind": "element", "id": doc } });
    let r = standing(&h, &session, &obs, &typing, "r1", false).await;
    assert_eq!(refusal(&r), "risk");
}

#[tokio::test]
async fn standing_refuses_tainted_or_suspicious_pause() {
    let h = harness();
    let (session, obs) = chat_ready(&h).await;
    let send = press(node_id(&obs, "Envoyer"));
    assert_eq!(
        refusal(&standing(&h, &session, &obs, &send, "r1", true).await),
        "tainted"
    );
    h.api.notify(
        "agent.event",
        json!({ "kind": "screen", "state": "paused", "turnId": "auto-1" }),
    );
    assert_eq!(
        refusal(&standing(&h, &session, &obs, &send, "r1", false).await),
        "tainted"
    );
    // An owner interruption ends the session: nothing is approved after it.
    let h = harness();
    let (session, obs) = chat_ready(&h).await;
    h.api.screen().stop(None);
    let send = press(node_id(&obs, "Envoyer"));
    assert_eq!(
        refusal(&standing(&h, &session, &obs, &send, "r1", false).await),
        "session"
    );
}

#[tokio::test]
async fn standing_refuses_wrong_run_or_session() {
    let h = harness();
    let (session, obs) = chat_ready(&h).await;
    let send = press(node_id(&obs, "Envoyer"));
    assert_eq!(
        refusal(&standing(&h, &session, &obs, &send, "r2", false).await),
        "session"
    );
    assert_eq!(
        refusal(&standing(&h, "other", &obs, &send, "r1", false).await),
        "session"
    );
    // A session the owner started (no automation) is not the grant's.
    let h = harness();
    h.screen.add_chat("Maman");
    grant_maman(&h).await;
    let session = h.start().await;
    let obs = typed(&h, &session, "Bonjour").await;
    let send = press(node_id(&obs, "Envoyer"));
    assert_eq!(
        refusal(&standing(&h, &session, &obs, &send, "r1", false).await),
        "session"
    );
    // No grant for that automation.
    let r = h
        .call(
            "grants.standing",
            json!({ "sessionId": session, "snapshotId": obs["snapshotId"], "action": send,
                    "automationId": "a2", "runId": "r1", "tainted": false }),
        )
        .await
        .unwrap();
    assert_eq!(refusal(&r), "no_grant");
}

#[tokio::test]
async fn standing_rate_limited_by_min_gap() {
    let h = harness();
    let (session, obs) = chat_ready(&h).await;
    let send = press(node_id(&obs, "Envoyer"));
    assert_eq!(
        standing(&h, &session, &obs, &send, "r1", false).await["approved"],
        true
    );
    let obs = h.observe(&session).await;
    let send = press(node_id(&obs, "Envoyer"));
    assert_eq!(
        refusal(&standing(&h, &session, &obs, &send, "r1", false).await),
        "rate"
    );
    // A day later (the grant's gap, minus the slack), the next run may send.
    let entry = send_grant_entry("a1").unwrap();
    let vault = h.api.screen().vault.clone().unwrap();
    let mut stored: StoredGrant =
        serde_json::from_slice(&vault.get(&entry).unwrap().unwrap()).unwrap();
    stored.last_used_at = Some(now_ms() - 86_400_000 + GAP_SLACK_MS + 60_000);
    vault
        .set(&entry, &serde_json::to_vec(&stored).unwrap())
        .unwrap();
    let obs = h.observe(&session).await;
    let send = press(node_id(&obs, "Envoyer"));
    assert_eq!(
        refusal(&standing(&h, &session, &obs, &send, "r1", false).await),
        "rate"
    );
    stored.last_used_at = Some(now_ms() - 86_400_000 + GAP_SLACK_MS - 60_000);
    vault
        .set(&entry, &serde_json::to_vec(&stored).unwrap())
        .unwrap();
    let obs = h.observe(&session).await;
    let send = press(node_id(&obs, "Envoyer"));
    assert_eq!(
        standing(&h, &session, &obs, &send, "r1", false).await["approved"],
        true
    );
}

#[tokio::test]
async fn grant_token_never_accepted_biometric_only() {
    // Even a grant token minted for a « Payer » click is refused there (Touch ID only).
    let h = harness();
    let (session, _) = chat_ready(&h).await;
    h.relabel_send("Payer");
    let obs = h.observe(&session).await;
    let pay = press(node_id(&obs, "Payer"));
    let digest = act_digest(
        obs["snapshotId"].as_str().unwrap(),
        &serde_json::from_value(pay.clone()).unwrap(),
    );
    let token = h.api.approvals.issue(digest, Kind::Grant, APPROVAL_TTL);
    let mut p = act_params(&session, &obs, &pay);
    p["approval"] = json!(token);
    let err = h.call("screen.act", p).await.unwrap_err();
    assert_eq!(err.code, crate::core_api::APPROVAL_REQUIRED);
}

#[tokio::test]
async fn first_action_waived_only_inside_grant_app() {
    let h = harness();
    h.screen.add_chat("Maman");
    grant_maman(&h).await;
    // A navigate action in the grant's app runs.
    let (session, _) = start_run(&h, "a1", "r1").await;
    let obs = h.observe(&session).await;
    h.call(
        "screen.act",
        act_params(&session, &obs, &press(node_id(&obs, "Document"))),
    )
    .await
    .unwrap();
    // Without a grant the session says so (the brain then confirms the first action).
    let (_, standing) = start_run(&h, "a2", "r1").await;
    assert!(!standing);
    // An action in another app ends the grant's session.
    let h = harness();
    h.screen.add_chat("Maman");
    create(
        &h,
        create_params("a1", &["org.exemple.autre"], "Maman", "Bonjour"),
        Some(true),
    )
    .await
    .unwrap();
    let (session, standing) = start_run(&h, "a1", "r1").await;
    assert!(standing);
    let obs = h.observe(&session).await;
    let err = h
        .call(
            "screen.act",
            act_params(&session, &obs, &press(node_id(&obs, "Document"))),
        )
        .await
        .unwrap_err();
    assert_eq!(err.data.unwrap()["reason"], "outside_grant_app");
    assert!(!h.api.screen().is_live(&session));
}

#[tokio::test]
async fn revoke_and_sync_delete_vault_entry_and_index() {
    let h = harness();
    for id in ["a1", "a2", "a3"] {
        create(
            &h,
            create_params(id, &[APP_KEY], "Maman", "Bonjour"),
            Some(true),
        )
        .await
        .unwrap();
    }
    let list = h.call("grants.list", json!({})).await.unwrap();
    assert_eq!(list["items"].as_array().unwrap().len(), 3);
    assert_eq!(list["items"][0]["lastUsedAt"], Value::Null);
    assert_eq!(list["items"][0]["appName"], "Éditeur (org.exemple.editeur)");
    h.call("grants.revoke", json!({ "automationId": "a1" }))
        .await
        .unwrap();
    // Idempotent.
    h.call("grants.revoke", json!({ "automationId": "a1" }))
        .await
        .unwrap();
    assert!(vault_entry(&h, "a1").is_none());
    let r = h
        .call("grants.sync", json!({ "automationIds": ["a2"] }))
        .await
        .unwrap();
    assert_eq!(r["revoked"], 1);
    assert!(vault_entry(&h, "a3").is_none() && vault_entry(&h, "a2").is_some());
    // The brain's own revocations and syncs audit themselves: the core tells it nothing.
    assert!(h.brain.lock().unwrap().is_empty());
    // The owner's « Retirer » in the settings: the brain is told, ids only, to audit it.
    h.api.screen().revoke_send_grant("a2").await.unwrap();
    assert_eq!(
        h.brain.lock().unwrap().as_slice(),
        [("grants.revoked", json!({ "automationId": "a2" }))]
    );
    // Nothing listed: nothing revoked, nothing told.
    h.api.screen().revoke_send_grant("a2").await.unwrap();
    assert_eq!(h.brain.lock().unwrap().len(), 1);
    assert!(vault_entry(&h, "a2").is_none());
    assert_eq!(h.api.screen().send_grants(), Some(vec![]));
    let index = std::fs::read_to_string(h._dir.path().join(FILE_NAME)).unwrap();
    assert_eq!(index, "[]");
    // A revoked grant approves nothing, and its automation may be granted again (new id).
    assert!(h
        .call("grants.sync", json!({ "automationIds": ["bad id"] }))
        .await
        .is_err());
}

#[tokio::test]
async fn voice_never_answers_grant_card() {
    let h = harness();
    h.api.set_voice_confirm(true);
    turn_running(&h);
    let call = h.call(
        "grants.create",
        create_params("a1", &[APP_KEY], "Maman", "Bonjour"),
    );
    let voice = async {
        let ev = h.ui_event(|e| e["kind"] == "grant_request").await;
        let u = crate::voice_confirm::VerifiedUtterance::started(
            "oui",
            Some(Instant::now() - Duration::from_secs(5)),
        );
        // Not a Legba card: a spoken « oui » is never an answer to it.
        assert_eq!(
            crate::voice_confirm::route(&u, &h.api, Instant::now() + Duration::from_secs(5)),
            Some(crate::voice_confirm::Routed::Dropped)
        );
        assert!(
            lock(&h.api.screen().grant_requests).contains_key(ev["requestId"].as_str().unwrap())
        );
        h.api
            .screen()
            .answer_grant_at(ev["requestId"].as_str().unwrap(), false, Instant::now())
            .unwrap();
    };
    let (r, ()) = tokio::join!(call, voice);
    assert_eq!(r.unwrap_err().code, GRANT_REFUSED);
    assert!(vault_entry(&h, "a1").is_none());
}

#[tokio::test]
async fn granted_run_opens_only_apps_of_its_keys() {
    let h = harness();
    h.screen.add_chat("Maman");
    grant_maman(&h).await;
    let open = |target: Value| h.call("system.open", json!({ "target": target }));
    // The grant's own app opens; the session goes on.
    let (session, _) = start_run(&h, "a1", "r1").await;
    open(json!({ "kind": "app", "name": "Éditeur" }))
        .await
        .unwrap();
    assert!(h.api.screen().is_live(&session));
    // Any other app, file or folder ends the granted session, and nothing opens.
    for target in [
        json!({ "kind": "app", "name": "Notes" }),
        json!({ "kind": "path", "path": "/h/a.txt" }),
        json!({ "kind": "reveal", "path": "/h/a.txt" }),
    ] {
        let (session, _) = start_run(&h, "a1", "r1").await;
        let err = open(target.clone()).await.unwrap_err();
        assert_eq!(err.data.unwrap()["reason"], "outside_grant_app", "{target}");
        assert!(!h.api.screen().is_live(&session), "{target}");
    }
    // Outside a granted session, apps open as before.
    let (session, _) = start_run(&h, "a2", "r1").await;
    open(json!({ "kind": "app", "name": "Notes" }))
        .await
        .unwrap();
    assert!(h.api.screen().is_live(&session));
}

#[tokio::test]
async fn granted_session_opens_only_its_grant_hosts() {
    let open = |session: &str, url: &str| json!({ "sessionId": session, "url": url });
    // A bundle grant: no address is its own, a catalog start neither; the session ends.
    let h = harness();
    h.screen.add_chat("Maman");
    grant_maman(&h).await;
    let (session, _) = start_run(&h, "a1", "r1").await;
    let err = h
        .call(
            "screen.open_url",
            open(&session, "https://www.youtube.com/"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.data.unwrap()["reason"], "outside_grant_app");
    assert!(!h.api.screen().is_live(&session));
    // A host grant: its own host goes on to the usual checks (here: the owner's card).
    let h = harness();
    create(
        &h,
        create_params("a1", &["mail.exemple.test"], "Maman", "Bonjour"),
        Some(true),
    )
    .await
    .unwrap();
    let (session, standing) = start_run(&h, "a1", "r1").await;
    assert!(standing);
    let err = h
        .call(
            "screen.open_url",
            open(&session, "https://mail.exemple.test/boite"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, crate::core_api::APPROVAL_REQUIRED);
    assert!(h.api.screen().is_live(&session));
    let err = h
        .call(
            "screen.open_url",
            open(&session, "https://autre.exemple.test/"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.data.unwrap()["reason"], "outside_grant_app");
}

// macOS bundle ids; the Windows and Linux lists are tested in the core's os_lists.rs.
#[cfg(target_os = "macos")]
#[test]
fn browser_chrome_acts_are_told_apart_from_page_acts() {
    let safari = AppInfo {
        pid: 1,
        bundle_id: Some("com.apple.Safari".into()),
        name: "Safari".into(),
    };
    let node = |web: bool| -> ifa_screen::AxNode {
        serde_json::from_value(json!({ "id": 1, "role": "AXTextField", "label": "Champ",
            "value": null, "secure": false, "frame": { "x": 0.0, "y": 0.0, "w": 10.0, "h": 10.0 },
            "enabled": true, "focused": true, "pressable": true, "depth": 1, "inWebArea": web }))
        .unwrap()
    };
    let (page_node, chrome_node) = (node(true), node(false));
    // Where the keyboard focus is: the grant's page, another page, outside any page.
    let (page, elsewhere, chrome) = (Some("mail.exemple.test"), Some("autre.exemple.test"), None);
    let key = |k: &str| ScreenAction::Key { keys: k.into() };
    let typing = ScreenAction::Type {
        text: "https://autre.exemple.test/".into(),
        target: None,
    };
    let click = ScreenAction::Click {
        target: ifa_screen::Target::Element { id: 1 },
        button: ifa_screen::MouseButton::Left,
        count: 1,
    };
    let host = vec!["mail.exemple.test".to_string()];
    let chrome_act = |a: &ScreenAction, t: Option<&ifa_screen::AxNode>, f: Option<&str>| {
        browser_chrome_act(&host, &safari, a, t, f)
    };
    // The address bar, a new tab or window, a focus off the grant's page: the browser itself.
    for k in ["cmd+l", "cmd+t", "cmd+n", "cmd+shift+n"] {
        assert!(chrome_act(&key(k), None, page), "{k}");
    }
    for focus in [chrome, elsewhere] {
        assert!(chrome_act(&key("enter"), None, focus), "{focus:?}");
        assert!(chrome_act(&typing, None, focus), "{focus:?}");
    }
    assert!(chrome_act(&click, Some(&chrome_node), page));
    assert!(chrome_act(&click, None, page));
    // In the page: Enter in the message box, typing in it, a click on it.
    assert!(!chrome_act(&key("enter"), None, page));
    assert!(!chrome_act(&typing, None, page));
    assert!(!chrome_act(&click, Some(&page_node), page));
    // An app the grant names by bundle id: no address bar to reach.
    let editor = AppInfo {
        bundle_id: Some(APP_KEY.into()),
        ..safari.clone()
    };
    assert!(!browser_chrome_act(
        &[APP_KEY.to_string()],
        &editor,
        &key("cmd+l"),
        None,
        None
    ));
    // Matched by its page host, whatever the app (an unknown browser): the browser rule.
    let other = AppInfo {
        bundle_id: Some("com.example.newbrowser".into()),
        ..safari.clone()
    };
    assert!(browser_chrome_act(&host, &other, &key("cmd+l"), None, page));
    assert!(browser_chrome_act(&host, &other, &typing, None, chrome));
    assert!(!browser_chrome_act(
        &host,
        &other,
        &key("enter"),
        None,
        page
    ));
}

#[tokio::test]
async fn granted_session_never_types_in_the_address_bar() {
    let h = harness();
    h.screen.add_chat("Maman");
    create(
        &h,
        create_params("a1", &["mail.exemple.test"], "Maman", "Bonjour"),
        Some(true),
    )
    .await
    .unwrap();
    // The grant's page in a browser; the fake's elements are outside any web area (chrome).
    let editor = ifa_screen::fakes::FakeScreen::editor();
    h.screen.windows.set_frontmost(Some(AppInfo {
        bundle_id: Some("com.apple.Safari".into()),
        name: "Safari".into(),
        ..editor
    }));
    h.screen
        .windows
        .set_url(WebUrl::Url("https://mail.exemple.test/".into()));
    let (session, standing) = start_run(&h, "a1", "r1").await;
    assert!(standing);
    let obs = h.observe(&session).await;
    let err = h
        .call(
            "screen.act",
            act_params(&session, &obs, &json!({ "kind": "key", "keys": "cmd+l" })),
        )
        .await
        .unwrap_err();
    assert_eq!(err.data.unwrap()["reason"], "outside_grant_app");
    assert!(!h.api.screen().is_live(&session));
}

#[tokio::test]
async fn granted_host_session_in_unknown_browser_never_reaches_its_chrome() {
    for action in [
        json!({ "kind": "key", "keys": "cmd+l" }),
        json!({ "kind": "type", "text": "https://autre.exemple.test/" }),
    ] {
        let h = harness();
        h.screen.add_chat("Maman");
        create(
            &h,
            create_params("a1", &["mail.exemple.test"], "Maman", "Bonjour"),
            Some(true),
        )
        .await
        .unwrap();
        // A browser the core does not know, on the granted host; focus outside any page.
        let editor = ifa_screen::fakes::FakeScreen::editor();
        h.screen.windows.set_frontmost(Some(AppInfo {
            bundle_id: Some("com.example.newbrowser".into()),
            name: "Nouveau".into(),
            ..editor
        }));
        h.screen
            .windows
            .set_url(WebUrl::Url("https://mail.exemple.test/".into()));
        let (session, standing) = start_run(&h, "a1", "r1").await;
        assert!(standing);
        // The keyboard focus in the browser's own address field, outside the page.
        let address = h.screen.ax.add(
            Some(h.screen.refs.window),
            ifa_screen::AxAttrs {
                role: "AXTextField".into(),
                description: Some("Adresse".into()),
                frame: Some(ifa_screen::Rect::new(110.0, 20.0, 400.0, 24.0)),
                enabled: true,
                ..ifa_screen::AxAttrs::default()
            },
        );
        h.screen.ax.set_focused(Some(address));
        let obs = h.observe(&session).await;
        let err = h
            .call("screen.act", act_params(&session, &obs, &action))
            .await
            .unwrap_err();
        assert_eq!(err.data.unwrap()["reason"], "outside_grant_app", "{action}");
        assert!(!h.api.screen().is_live(&session));
    }
}
