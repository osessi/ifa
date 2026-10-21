//! Tests du client et du superviseur avec un faux cerveau Node (`tests/fixtures/fake-brain.mjs`).
//! Nécessite `node` dans le PATH.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ifa_desktop_lib::brain::{
    spawn_brain, BrainInit, BrainStatus, CommandSpec, InboundError, InboundHandler, InitError,
    RestartPolicy, RpcError, Supervisor, SupervisorConfig, DEFAULT_CALL_TIMEOUT,
};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::{timeout, Instant};
use zeroize::Zeroizing;

fn fake_brain(args: &[&str]) -> CommandSpec {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-brain.mjs");
    let mut argv: Vec<OsString> = vec![script.into()];
    argv.extend(args.iter().map(OsString::from));
    CommandSpec {
        program: "node".into(),
        args: argv,
        cwd: None,
    }
}

/// Lance un superviseur et renvoie le flux de ses statuts.
fn supervise(
    cmd: CommandSpec,
    config: SupervisorConfig,
) -> (Supervisor, mpsc::UnboundedReceiver<BrainStatus>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let sup = Supervisor::spawn(cmd, config, move |s| {
        let _ = tx.send(s);
    });
    (sup, rx)
}

/// Lit les statuts jusqu'à celui qui satisfait `stop` (inclus).
/// Sans garde-fou : en temps simulé, un délai serait avancé dès que le runtime attend le processus.
async fn statuses_until(
    rx: &mut mpsc::UnboundedReceiver<BrainStatus>,
    stop: impl Fn(&BrainStatus) -> bool,
) -> Vec<BrainStatus> {
    let mut seen = Vec::new();
    loop {
        let s = rx.recv().await.expect("superviseur arrêté");
        let done = stop(&s);
        seen.push(s);
        if done {
            return seen;
        }
    }
}

/// Comme `statuses_until`, avec un garde-fou de 20 s (tests en temps réel uniquement).
async fn statuses_until_real(
    rx: &mut mpsc::UnboundedReceiver<BrainStatus>,
    stop: impl Fn(&BrainStatus) -> bool,
) -> Vec<BrainStatus> {
    timeout(Duration::from_secs(20), statuses_until(rx, stop))
        .await
        .expect("statut attendu")
}

fn restarts(statuses: &[BrainStatus]) -> Vec<(u32, u64)> {
    statuses
        .iter()
        .filter_map(|s| match s {
            BrainStatus::Restarting { attempt, delay_ms } => Some((*attempt, *delay_ms)),
            _ => None,
        })
        .collect()
}

fn fast_policy() -> RestartPolicy {
    RestartPolicy {
        base_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(80),
        max_failures: 10,
        stable_after: Duration::from_millis(500),
    }
}

#[tokio::test]
async fn brain_does_not_inherit_node_options() {
    // Le test est le seul de ce binaire à modifier l'environnement du parent.
    std::env::set_var("NODE_OPTIONS", "--max-old-space-size=1");
    let brain = spawn_brain(&fake_brain(&["healthy"]), DEFAULT_CALL_TIMEOUT, None).unwrap();
    let env = brain.client.call("test.env", json!({})).await.unwrap();
    std::env::remove_var("NODE_OPTIONS");
    assert_eq!(env["nodeOptions"], json!(null));
    assert!(env["path"].is_string(), "PATH doit être transmis");
}

#[tokio::test]
async fn ignores_non_json_lines() {
    let brain = spawn_brain(&fake_brain(&["noisy"]), DEFAULT_CALL_TIMEOUT, None).unwrap();
    let result = brain.client.call("system.ping", json!({})).await.unwrap();
    assert_eq!(result, json!({ "pong": true, "version": "fake" }));
}

/// Notifications reçues du cerveau.
struct Inbox(mpsc::UnboundedSender<(String, serde_json::Value)>);

#[async_trait]
impl InboundHandler for Inbox {
    async fn request(
        &self,
        _method: &str,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, InboundError> {
        Err(InboundError::method_not_found())
    }

    fn notify(&self, method: &str, params: serde_json::Value) {
        let _ = self.0.send((method.to_string(), params));
    }
}

#[tokio::test]
async fn notifications_flow_both_ways_through_the_supervisor() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let config = SupervisorConfig {
        inbound: Some(Arc::new(Inbox(tx))),
        ..SupervisorConfig::default()
    };
    let (sup, mut statuses) = supervise(fake_brain(&["healthy"]), config);
    statuses_until_real(&mut statuses, |s| *s == BrainStatus::Ready).await;
    sup.notify("test.notify", json!({ "text": "bonjour" }))
        .await
        .unwrap();
    let (method, params) = timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("notification du cerveau")
        .unwrap();
    assert_eq!(method, "test.notified");
    assert_eq!(params, json!({ "text": "bonjour" }));
    sup.shutdown().await;
}

#[tokio::test]
async fn remote_error_is_returned() {
    let brain = spawn_brain(&fake_brain(&["healthy"]), DEFAULT_CALL_TIMEOUT, None).unwrap();
    let err = brain.client.call("nope", json!({})).await.unwrap_err();
    assert_eq!(
        err,
        RpcError::Remote {
            code: -32601,
            message: "Method not found".into()
        }
    );
}

#[tokio::test]
async fn pending_call_fails_when_brain_exits() {
    let brain = spawn_brain(&fake_brain(&["healthy"]), DEFAULT_CALL_TIMEOUT, None).unwrap();
    let err = brain.client.call("test.exit", json!({})).await.unwrap_err();
    assert_eq!(err, RpcError::Closed);
}

#[tokio::test(start_paused = true)]
async fn call_times_out() {
    let brain = spawn_brain(&fake_brain(&["mute"]), DEFAULT_CALL_TIMEOUT, None).unwrap();
    let start = Instant::now();
    let err = brain
        .client
        .call("system.ping", json!({}))
        .await
        .unwrap_err();
    assert_eq!(err, RpcError::Timeout);
    let waited = start.elapsed();
    assert!(
        waited >= Duration::from_secs(10) && waited < Duration::from_secs(11),
        "{waited:?}"
    );
}

/// Temps simulé : les attentes de relance (1 s … 30 s) passent instantanément.
#[tokio::test(start_paused = true)]
async fn restarts_with_backoff() {
    let (_sup, mut rx) = supervise(fake_brain(&["exit"]), SupervisorConfig::default());
    let seen = statuses_until(&mut rx, |s| matches!(s, BrainStatus::Failed { .. })).await;
    assert_eq!(
        restarts(&seen),
        vec![
            (1, 1000),
            (2, 2000),
            (3, 4000),
            (4, 8000),
            (5, 16000),
            (6, 30000),
            (7, 30000),
            (8, 30000),
            (9, 30000),
        ]
    );
    assert!(!seen.contains(&BrainStatus::Ready));
    assert_eq!(
        seen.iter().filter(|s| **s == BrainStatus::Starting).count(),
        10,
        "10 lancements, 10 échecs"
    );
    // Plus aucune relance après Failed.
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn sends_init_after_start() {
    let init: ifa_desktop_lib::brain::InitFn = Arc::new(|| {
        Ok(BrainInit {
            db_path: PathBuf::from("/data/ifa.db"),
            db_key_hex: Zeroizing::new("ab".repeat(32)),
            models_dir: None,
            hardware: None,
        })
    });
    let config = SupervisorConfig {
        init: Some(init),
        ..SupervisorConfig::default()
    };
    let (sup, mut rx) = supervise(fake_brain(&["healthy"]), config);
    let seen = statuses_until_real(&mut rx, |s| *s == BrainStatus::Ready).await;
    assert_eq!(seen, vec![BrainStatus::Starting, BrainStatus::Ready]);
    assert_eq!(sup.status(), BrainStatus::Ready);
    let received = sup.call("test.lastInit", json!({})).await.unwrap();
    assert_eq!(
        received,
        json!({ "dbPath": "/data/ifa.db", "dbKeyHex": "ab".repeat(32) })
    );
    sup.shutdown().await;
}

#[tokio::test]
async fn init_sends_models_dir_and_hardware() {
    let init: ifa_desktop_lib::brain::InitFn = Arc::new(|| {
        Ok(BrainInit {
            db_path: PathBuf::from("/data/ifa.db"),
            db_key_hex: Zeroizing::new("ab".repeat(32)),
            models_dir: Some(PathBuf::from("/data/models")),
            hardware: Some(ifa_platform::HardwareInfo {
                os: "macos".into(),
                arch: "x86_64".into(),
                apple_silicon: false,
                ram_gb: 16.0,
                physical_cores: 4,
                gpu: "none".into(),
                vram_gb: None,
                on_battery: false,
                cpu_brand: "Test CPU".into(),
            }),
        })
    });
    let config = SupervisorConfig {
        init: Some(init),
        ..SupervisorConfig::default()
    };
    let (sup, mut rx) = supervise(fake_brain(&["healthy"]), config);
    statuses_until_real(&mut rx, |s| *s == BrainStatus::Ready).await;
    let received = sup.call("test.lastInit", json!({})).await.unwrap();
    assert_eq!(received["modelsDir"], json!("/data/models"));
    assert_eq!(received["hardware"]["appleSilicon"], json!(false));
    // Le JSON relu par Node rend 16.0 sous la forme 16.
    assert_eq!(received["hardware"]["ramGb"].as_f64(), Some(16.0));
    assert_eq!(received["hardware"]["cpuBrand"], json!("Test CPU"));
    sup.shutdown().await;
}

#[tokio::test]
async fn init_error_fails_without_restart() {
    let calls = Arc::new(Mutex::new(0));
    let counter = calls.clone();
    let init: ifa_desktop_lib::brain::InitFn = Arc::new(move || {
        *counter.lock().unwrap() += 1;
        Err(InitError("clé indisponible".into()))
    });
    let config = SupervisorConfig {
        init: Some(init),
        policy: fast_policy(),
        ..SupervisorConfig::default()
    };
    let (sup, mut rx) = supervise(fake_brain(&["healthy"]), config);
    let seen = statuses_until_real(&mut rx, |s| matches!(s, BrainStatus::Failed { .. })).await;
    assert_eq!(
        seen,
        vec![
            BrainStatus::Starting,
            BrainStatus::Failed {
                message: "clé indisponible".into()
            }
        ]
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(rx.try_recv().is_err(), "pas de relance");
    assert_eq!(*calls.lock().unwrap(), 1);
    assert_eq!(
        sup.call("system.ping", json!({})).await,
        Err(RpcError::NotReady)
    );
}

#[tokio::test]
async fn failure_counter_resets_after_stable_run() {
    let dir = std::env::temp_dir().join(format!("ifa-flaky-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let counter = dir.join("launches");
    let _ = std::fs::remove_file(&counter);
    let cmd = fake_brain(&["flaky", counter.to_str().unwrap(), "3"]);
    let config = SupervisorConfig {
        policy: fast_policy(),
        ..SupervisorConfig::default()
    };
    let (sup, mut rx) = supervise(cmd, config);

    // 3 échecs puis démarrage réussi.
    let seen = statuses_until_real(&mut rx, |s| *s == BrainStatus::Ready).await;
    assert_eq!(restarts(&seen), vec![(1, 10), (2, 20), (3, 40)]);

    // Arrêt immédiat : le compteur continue.
    let _ = sup.call("test.exit", json!({})).await;
    let seen = statuses_until_real(&mut rx, |s| *s == BrainStatus::Ready).await;
    assert_eq!(restarts(&seen), vec![(4, 80)]);

    // Arrêt après une période stable : le compteur repart de zéro.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let _ = sup.call("test.exit", json!({})).await;
    let seen = statuses_until_real(&mut rx, |s| *s == BrainStatus::Ready).await;
    assert_eq!(restarts(&seen), vec![(1, 10)]);

    sup.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_kills_brain() {
    let (sup, mut rx) = supervise(fake_brain(&["healthy"]), SupervisorConfig::default());
    statuses_until_real(&mut rx, |s| *s == BrainStatus::Ready).await;
    let pid = sup.call("test.pid", json!({})).await.unwrap();
    sup.shutdown().await;
    let alive = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .unwrap()
        .success();
    assert!(!alive, "le cerveau doit être arrêté");
    assert_eq!(
        sup.call("system.ping", json!({})).await,
        Err(RpcError::NotReady)
    );
}

fn with_init(policy: RestartPolicy) -> SupervisorConfig {
    let init: ifa_desktop_lib::brain::InitFn = Arc::new(|| {
        Ok(BrainInit {
            db_path: PathBuf::from("/data/ifa.db"),
            db_key_hex: Zeroizing::new("ab".repeat(32)),
            models_dir: None,
            hardware: None,
        })
    });
    SupervisorConfig {
        init: Some(init),
        policy,
        ..SupervisorConfig::default()
    }
}

/// Seul un refus de `brain.init` parle de la base ; un refus du ping reste générique.
#[tokio::test]
async fn handshake_remote_errors_fail_with_step_specific_message() {
    for (mode, expected) in [
        ("init-error", "le cerveau n'a pas pu ouvrir la base"),
        ("ping-error", "le cerveau a refusé le démarrage"),
    ] {
        let (_sup, mut rx) = supervise(fake_brain(&[mode]), with_init(fast_policy()));
        let seen = statuses_until_real(&mut rx, |s| matches!(s, BrainStatus::Failed { .. })).await;
        assert_eq!(
            seen,
            vec![
                BrainStatus::Starting,
                BrainStatus::Failed {
                    message: expected.into()
                }
            ],
            "{mode}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(rx.try_recv().is_err(), "{mode} : pas de relance");
    }
}

/// Gestionnaire de test : `hardware.probe` répond tout de suite, `slow.op` dort 2 s.
struct TestInbound;

#[async_trait]
impl InboundHandler for TestInbound {
    async fn request(
        &self,
        method: &str,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, InboundError> {
        match method {
            "hardware.probe" => Ok(json!({ "cpuBrand": "test" })),
            "slow.op" => {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Ok(json!({ "slow": true }))
            }
            _ => Err(InboundError {
                code: -32601,
                message: "Method not found".into(),
            }),
        }
    }

    fn notify(&self, _method: &str, _params: serde_json::Value) {}
}

fn inbound() -> Option<Arc<dyn InboundHandler>> {
    Some(Arc::new(TestInbound))
}

#[tokio::test]
async fn inbound_request_gets_response() {
    let brain = spawn_brain(
        &fake_brain(&["calls-core"]),
        DEFAULT_CALL_TIMEOUT,
        inbound(),
    )
    .unwrap();
    brain
        .client
        .call("core.trigger", json!({ "method": "hardware.probe" }))
        .await
        .unwrap();
    let echoed = brain.client.call("echo.last", json!({})).await.unwrap();
    assert_eq!(echoed, json!({ "result": { "cpuBrand": "test" } }));
}

/// Temps réel : avec un temps simulé, l'attente de 2 s du gestionnaire serait avancée dès que le
/// runtime attend le processus, ce qui fausserait la mesure.
#[tokio::test]
async fn slow_inbound_does_not_block_calls() {
    let brain = spawn_brain(
        &fake_brain(&["calls-core"]),
        DEFAULT_CALL_TIMEOUT,
        inbound(),
    )
    .unwrap();
    brain
        .client
        .call("core.trigger", json!({ "method": "slow.op" }))
        .await
        .unwrap();
    let start = std::time::Instant::now();
    let pong = timeout(
        Duration::from_millis(200),
        brain.client.call("system.ping", json!({})),
    )
    .await
    .expect("ping bloqué par la requête entrante lente")
    .unwrap();
    assert_eq!(pong["pong"], json!(true));
    assert!(start.elapsed() < Duration::from_millis(200));
    // La réponse lente finit par partir.
    let echoed = brain.client.call("echo.last", json!({})).await.unwrap();
    assert_eq!(echoed, json!({ "result": { "slow": true } }));
}

#[tokio::test]
async fn inbound_without_handler_is_method_not_found() {
    let brain = spawn_brain(&fake_brain(&["calls-core"]), DEFAULT_CALL_TIMEOUT, None).unwrap();
    brain
        .client
        .call("core.trigger", json!({ "method": "hardware.probe" }))
        .await
        .unwrap();
    let echoed = brain.client.call("echo.last", json!({})).await.unwrap();
    assert_eq!(echoed["error"]["code"], json!(-32601));
}

#[tokio::test]
async fn notify_sends_notification_without_id() {
    let brain = spawn_brain(&fake_brain(&["healthy"]), DEFAULT_CALL_TIMEOUT, None).unwrap();
    brain
        .client
        .notify(
            "secrets.changed",
            json!({ "name": "provider.openai.api_key" }),
        )
        .await
        .unwrap();
    let seen = brain
        .client
        .call("test.notifications", json!({}))
        .await
        .unwrap();
    assert_eq!(
        seen,
        json!([{
            "jsonrpc": "2.0",
            "method": "secrets.changed",
            "params": { "name": "provider.openai.api_key" }
        }])
    );
}

#[tokio::test]
async fn supervisor_notify_is_noop_when_brain_down() {
    let policy = RestartPolicy {
        max_failures: 1,
        ..fast_policy()
    };
    let (sup, mut rx) = supervise(
        fake_brain(&["exit"]),
        SupervisorConfig {
            policy,
            ..SupervisorConfig::default()
        },
    );
    statuses_until_real(&mut rx, |s| matches!(s, BrainStatus::Failed { .. })).await;
    let sent = timeout(
        Duration::from_secs(1),
        sup.notify(
            "secrets.changed",
            json!({ "name": "provider.openai.api_key" }),
        ),
    )
    .await
    .expect("notify ne doit pas attendre un cerveau absent");
    assert_eq!(sent, Err(RpcError::NotReady));
    sup.shutdown().await;
}

#[tokio::test]
async fn supervisor_notify_reaches_ready_brain() {
    let (sup, mut rx) = supervise(fake_brain(&["healthy"]), SupervisorConfig::default());
    statuses_until_real(&mut rx, |s| matches!(s, BrainStatus::Ready)).await;
    sup.notify(
        "secrets.changed",
        json!({ "name": "provider.openai.api_key" }),
    )
    .await
    .unwrap();
    let seen = sup.call("test.notifications", json!({})).await.unwrap();
    assert_eq!(seen[0]["method"], json!("secrets.changed"));
    assert!(seen[0].get("id").is_none());
    sup.shutdown().await;
}

/// Test core: never the real system (no `open`, no Touch ID).
fn test_core() -> Arc<ifa_desktop_lib::core_api::CoreApi> {
    Arc::new(ifa_desktop_lib::core_api::CoreApi::with_platform(
        Arc::new(ifa_vault::MemoryVault::new()),
        Arc::new(ifa_platform::UnsupportedSystem),
        Arc::new(ifa_platform::UnsupportedBiometric),
        Arc::new(ifa_platform::BasicHardware),
    ))
}

/// "Fa, stop" during a turn: the core sends `agent.cancel` for that turn; with no running turn,
/// nothing is sent.
#[tokio::test]
async fn stop_requested_cancels_turn() {
    let core = test_core();
    let config = SupervisorConfig {
        inbound: Some(core.clone()),
        ..SupervisorConfig::default()
    };
    let (sup, mut statuses) = supervise(fake_brain(&["healthy"]), config);
    statuses_until_real(&mut statuses, |s| *s == BrainStatus::Ready).await;

    assert!(!ifa_desktop_lib::agent::cancel_running_turn(&core, &sup)
        .await
        .unwrap());
    core.notify(
        "agent.event",
        json!({ "turnId": "t1", "kind": "state", "state": "thinking" }),
    );
    assert!(ifa_desktop_lib::agent::cancel_running_turn(&core, &sup)
        .await
        .unwrap());
    let seen = sup.call("test.requests", json!({})).await.unwrap();
    let cancels: Vec<_> = seen
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "agent.cancel")
        .collect();
    assert_eq!(cancels.len(), 1);
    assert_eq!(cancels[0]["params"], json!({ "turnId": "t1" }));
    sup.shutdown().await;
}

/// Notifications a fake brain has received with `method`.
async fn received(sup: &Supervisor, method: &str) -> Vec<serde_json::Value> {
    let seen = sup.call("test.notifications", json!({})).await.unwrap();
    seen.as_array()
        .unwrap()
        .iter()
        .filter(|n| n["method"] == method)
        .map(|n| n["params"].clone())
        .collect()
}

/// Crashes the fake brain and waits until the supervisor has it ready again.
async fn crash_and_wait_ready(sup: &Supervisor, rx: &mut mpsc::UnboundedReceiver<BrainStatus>) {
    let _ = sup.call("test.exit", json!({})).await;
    statuses_until_real(rx, |s| *s == BrainStatus::Ready).await;
}

#[tokio::test]
async fn launch_sent_once_across_brain_restart() {
    use ifa_desktop_lib::system_events::PowerRelay;
    let relay = PowerRelay::new(42);
    let config = SupervisorConfig {
        policy: fast_policy(),
        ..SupervisorConfig::default()
    };
    let (sup, mut rx) = supervise(fake_brain(&["healthy"]), config);
    statuses_until_real(&mut rx, |s| *s == BrainStatus::Ready).await;
    relay.flush(&sup).await;
    relay.flush(&sup).await;
    assert_eq!(
        received(&sup, "system.power").await,
        vec![json!({ "state": "launch", "at": 42 })]
    );

    crash_and_wait_ready(&sup, &mut rx).await;
    relay.push(ifa_platform::PowerEvent::Unlock, 50);
    relay.flush(&sup).await;
    assert_eq!(
        received(&sup, "system.power").await,
        vec![json!({ "state": "unlock", "at": 50 })],
        "the restarted brain is not told about a launch"
    );
    sup.shutdown().await;
}

#[tokio::test]
async fn power_events_buffered_while_restarting() {
    use ifa_desktop_lib::system_events::{PowerRelay, KEPT_EVENTS};
    use ifa_platform::PowerEvent;
    let relay = PowerRelay::new(1);
    // A slow restart: the events below arrive while no brain is ready.
    let policy = RestartPolicy {
        base_delay: Duration::from_millis(500),
        ..fast_policy()
    };
    let config = SupervisorConfig {
        policy,
        ..SupervisorConfig::default()
    };
    let (sup, mut rx) = supervise(fake_brain(&["healthy"]), config);
    statuses_until_real(&mut rx, |s| *s == BrainStatus::Ready).await;
    relay.flush(&sup).await;

    let _ = sup.call("test.exit", json!({})).await;
    statuses_until_real(&mut rx, |s| matches!(s, BrainStatus::Restarting { .. })).await;
    relay.push(PowerEvent::Sleep, 10);
    for at in 0..KEPT_EVENTS as u64 {
        relay.push(PowerEvent::Wake, 20 + at);
    }
    relay.flush(&sup).await; // brain not ready: everything is kept
    statuses_until_real(&mut rx, |s| *s == BrainStatus::Ready).await;
    relay.flush(&sup).await;

    let got = received(&sup, "system.power").await;
    let want: Vec<_> = (0..KEPT_EVENTS as u64)
        .map(|at| json!({ "state": "wake", "at": 20 + at }))
        .collect();
    assert_eq!(
        got, want,
        "the last {KEPT_EVENTS}, in order, oldest dropped"
    );
    sup.shutdown().await;
}
