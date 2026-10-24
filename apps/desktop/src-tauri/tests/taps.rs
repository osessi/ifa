//! Taps against a fake Node brain (`tests/fixtures/fake-brain.mjs`): what the core sends
//! (`triggers.hardware`, `triggers.config`, `triggers.fire`). Needs `node` in the PATH.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ifa_desktop_lib::brain::{BrainStatus, CommandSpec, Supervisor, SupervisorConfig};
use ifa_desktop_lib::taps::{self, FireQueue, TapHub};
use ifa_taps::{Side, TapEvent, TapKind};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::timeout;

async fn ready_brain() -> Arc<Supervisor> {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-brain.mjs");
    let cmd = CommandSpec {
        program: "node".into(),
        args: vec![OsString::from(script), "healthy".into()],
        cwd: None,
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let sup = Supervisor::spawn(cmd, SupervisorConfig::default(), move |s| {
        let _ = tx.send(s);
    });
    timeout(Duration::from_secs(20), async {
        while rx.recv().await != Some(BrainStatus::Ready) {}
    })
    .await
    .expect("brain ready");
    Arc::new(sup)
}

async fn requests(sup: &Supervisor, method: &str) -> Vec<Value> {
    let all = sup.call("test.requests", json!({})).await.unwrap();
    all.as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == method)
        .map(|r| r["params"].clone())
        .collect()
}

#[tokio::test]
async fn hardware_report_sent_on_ready_and_device_change() {
    let sup = ready_brain().await;
    let hub = Mutex::new(TapHub::default());
    // Brain ready, then a newly opened microphone: the same refresh each time.
    taps::refresh(&sup, &hub).await;
    assert!(
        hub.lock().unwrap().has_detector(),
        "bindings read after the report"
    );
    taps::refresh(&sup, &hub).await;
    let notes = sup.call("test.notifications", json!({})).await.unwrap();
    let reports: Vec<&Value> = notes
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["method"] == "triggers.hardware")
        .collect();
    assert_eq!(reports.len(), 2);
    assert_eq!(
        reports[0]["params"],
        json!({ "sideAvailable": false, "accelerometer": false })
    );
    assert_eq!(requests(&sup, "triggers.config").await.len(), 2);
    sup.shutdown().await;
}

#[tokio::test]
async fn tap_fire_reaches_the_brain() {
    let sup = ready_brain().await;
    let hub = Mutex::new(TapHub::default());
    taps::sync(&sup, &hub).await;
    let hit = hub.lock().unwrap().on_event(&TapEvent {
        count: 2,
        side: Some(Side::Right),
        at: Instant::now(),
        confidence: 0.9,
        kind: TapKind::Knock,
    });
    let Some(taps::Hit::Fire(rule_id)) = hit else {
        panic!("no fire: {hit:?}");
    };
    let (queue, rx) = FireQueue::new();
    queue.push(rule_id);
    drop(queue);
    let brain = Arc::clone(&sup);
    taps::forward_fires(rx, move |params| {
        let brain = Arc::clone(&brain);
        async move {
            brain.call("triggers.fire", params).await.unwrap();
        }
    })
    .await;
    assert_eq!(
        requests(&sup, "triggers.fire").await,
        [json!({ "source": "tap", "ruleId": "listen" })]
    );
    sup.shutdown().await;
}
