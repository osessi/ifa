//! Snapshot / transient / promise / restore round trips on a private named pasteboard: the
//! owner's clipboard is never read nor written, nothing prompts. Exits non-zero on failure.
#[cfg(target_os = "macos")]
fn main() {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use s2_paste_spike::mac::*;

    let pb = NSPasteboard::pasteboardWithUniqueName();
    let png: Vec<u8> = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    let original: Snapshot = vec![
        vec![
            (
                "public.utf8-plain-text".into(),
                "Bonjour Awa, voilà le devis — à demain 👍"
                    .as_bytes()
                    .to_vec(),
            ),
            ("public.rtf".into(), b"{\\rtf1 Bonjour}".to_vec()),
            ("org.ifa.custom".into(), vec![0, 1, 2, 255]),
        ],
        vec![("public.png".into(), png)],
    ];
    restore(&pb, &original);
    let snap = snapshot(&pb);
    // The pasteboard server adds derived types (RTF also reads as public.utf16-external-plain-text):
    // a snapshot is a superset of what was written, and restoring it must be a fixed point.
    for (i, item) in original.iter().enumerate() {
        assert!(
            item.iter().all(|e| snap[i].contains(e)),
            "snapshot keeps every written type and byte"
        );
    }
    let derived: Vec<&String> = snap
        .iter()
        .flatten()
        .map(|(t, _)| t)
        .filter(|t| !original.iter().flatten().any(|(o, _)| o == *t))
        .collect();
    println!("ok  snapshot: 2 items, written types kept, derived types {derived:?}");

    let cc = publish_transient(&pb, "Koffi");
    let types: Vec<String> = pb.types().unwrap().iter().map(|t| t.to_string()).collect();
    assert!(
        MARKERS.iter().all(|m| types.iter().any(|t| t == m)),
        "markers present: {types:?}"
    );
    // SAFETY: framework static.
    let s = pb.stringForType(unsafe { NSPasteboardTypeString }).unwrap();
    assert_eq!(s.to_string(), "Koffi");
    println!("ok  transient text with the 3 markers");

    assert_eq!(pb.changeCount(), cc);
    pb.clearContents(); // someone else copies meanwhile
    assert_ne!(
        pb.changeCount(),
        cc,
        "a foreign write moves changeCount: the restore is skipped"
    );
    println!("ok  changeCount guard sees a foreign write");

    restore(&pb, &snap);
    assert_eq!(snapshot(&pb), snap);
    println!("ok  restore gives back every item (snapshot -> restore -> snapshot is identical)");

    let receipts = Arc::new(Receipts::default());
    let (cc, _provider) = publish_promise(&pb, "Promesse 👍", receipts.clone());
    assert!(cc > 0);
    // SAFETY: framework static.
    let s = pb.stringForType(unsafe { NSPasteboardTypeString }).unwrap();
    assert_eq!(s.to_string(), "Promesse 👍");
    assert_eq!(
        receipts.at.lock().unwrap().len(),
        1,
        "one read = one receipt"
    );
    println!("ok  promise: rendered on read, receipt recorded");
    restore(&pb, &original);
    pump_until(Duration::from_millis(50), || false);
    assert!(
        receipts.lost.load(std::sync::atomic::Ordering::SeqCst),
        "ownership loss reported"
    );
    println!("ok  promise owner told when it loses the pasteboard");

    // Cost of a big clipboard (a 5 MB image).
    let big: Snapshot = vec![vec![("public.tiff".into(), vec![7u8; 5 * 1024 * 1024])]];
    restore(&pb, &big);
    let t = Instant::now();
    let s = snapshot(&pb);
    let read = t.elapsed();
    let t = Instant::now();
    restore(&pb, &s);
    println!(
        "ok  5 MB item: snapshot {:?}, restore {:?}",
        read,
        t.elapsed()
    );
    println!("selfcheck passed");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
