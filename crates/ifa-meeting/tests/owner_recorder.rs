//! OWNER ONLY (`cargo test -p ifa-meeting --test owner_recorder -- --ignored --nocapture`):
//! records 15 s from the real microphone and the computer's sound. macOS asks for the
//! system-audio permission when the loopback starts. Play a video meanwhile. Prints levels,
//! states and durations only; the folder is deleted at the end.

use std::time::Duration;

use ifa_meeting::{read_wav, Recorder};

#[test]
#[ignore = "opens the real microphone and loopback (permission prompt)"]
fn owner_records_mic_and_system() {
    println!("loopback supported: {}", ifa_meeting::loopback_supported());
    let tmp = tempfile::tempdir().unwrap();
    let rec = Recorder::start(&tmp.path().join("owner")).expect("start");
    println!("system state at start: {:?}", rec.system_state());
    for s in 0..15 {
        std::thread::sleep(Duration::from_secs(1));
        let (m, y) = rec.levels();
        println!(
            "{s:>2} s  mic rms {m:.4}  system rms {y:.4}  {:?}",
            rec.system_state()
        );
    }
    let r = rec.stop().expect("stop");
    println!(
        "seconds {:.2}, system state {:?}",
        r.seconds, r.system_state
    );
    println!("mic samples {}", read_wav(&r.mic).unwrap().len());
    if let Some(p) = &r.system {
        println!("system samples {}", read_wav(p).unwrap().len());
    }
}
