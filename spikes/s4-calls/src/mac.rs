use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use objc2_app_kit::NSRunningApplication;
use objc2_application_services::{AXError, AXIsProcessTrusted, AXObserver, AXUIElement};
use objc2_core_foundation::{
    kCFRunLoopDefaultMode, CFArray, CFRetained, CFRunLoop, CFString, CFType,
};
use objc2_foundation::NSString;

const NOTIFICATION_CENTER: &str = "com.apple.notificationcenterui";
const MAX_DEPTH: usize = 10;
const MAX_NODES: usize = 300;

static START: OnceLock<Instant> = OnceLock::new();
static PRESS: OnceLock<Option<String>> = OnceLock::new();

fn ms() -> u128 {
    START.get().unwrap().elapsed().as_millis()
}

fn copy_attr(el: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let mut raw: *const CFType = ptr::null();
    // SAFETY: valid out pointer; returned +1.
    let err =
        unsafe { el.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut raw)) };
    let p = NonNull::new(raw as *mut CFType)?;
    // SAFETY: create rule.
    (err == AXError::Success).then(|| unsafe { CFRetained::from_raw(p) })
}

fn str_attr(el: &AXUIElement, name: &str) -> Option<String> {
    copy_attr(el, name)?
        .downcast::<CFString>()
        .ok()
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

fn actions(el: &AXUIElement) -> Vec<String> {
    let mut raw: *const CFArray = ptr::null();
    // SAFETY: valid out pointer.
    let err = unsafe { el.copy_action_names(NonNull::from(&mut raw)) };
    let Some(p) = NonNull::new(raw as *mut CFArray) else {
        return Vec::new();
    };
    if err != AXError::Success {
        return Vec::new();
    }
    // SAFETY: create rule; an array of CFString.
    let arr: CFRetained<CFArray<CFString>> =
        unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(p)) };
    arr.iter().map(|s| s.to_string()).collect()
}

fn children(el: &AXUIElement) -> Vec<CFRetained<AXUIElement>> {
    let Some(v) = copy_attr(el, "AXChildren").and_then(|v| v.downcast::<CFArray>().ok()) else {
        return Vec::new();
    };
    // SAFETY: AXChildren is an array of AXUIElement.
    let arr: CFRetained<CFArray<AXUIElement>> = unsafe { CFRetained::cast_unchecked(v) };
    arr.iter().collect()
}

fn short(s: &str) -> String {
    let t: String = s.chars().take(80).collect();
    if s.chars().count() > 80 {
        format!("{t}…")
    } else {
        t
    }
}

/// Custom action names read like "Name:Accept\nTarget:0x0\nSelector:(null)": the label part.
fn action_label(a: &str) -> &str {
    a.strip_prefix("Name:")
        .and_then(|r| r.split('\n').next())
        .unwrap_or(a)
}

struct Pressable {
    label: String,
    el: CFRetained<AXUIElement>,
    action: String,
}

fn dump(window: &AXUIElement) {
    let t = Instant::now();
    let mut loose = Vec::new();
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut pressable: Vec<Pressable> = Vec::new();
    let mut stack: Vec<(CFRetained<AXUIElement>, usize, Option<usize>)> =
        vec![(CFRetained::from(window), 0, None)];
    let mut n = 0;
    while let Some((el, depth, mut group)) = stack.pop() {
        n += 1;
        if n > MAX_NODES {
            println!("  … cut at {MAX_NODES} nodes");
            break;
        }
        let role = str_attr(&el, "AXRole").unwrap_or_default();
        let sub = str_attr(&el, "AXSubrole");
        let title = str_attr(&el, "AXTitle");
        let desc = str_attr(&el, "AXDescription");
        let ident = str_attr(&el, "AXIdentifier");
        let value = (role == "AXStaticText")
            .then(|| str_attr(&el, "AXValue"))
            .flatten();
        let acts = actions(&el);
        println!(
            "  {}{role}{}{}{}{}{}{}",
            "  ".repeat(depth),
            sub.as_ref().map(|s| format!(" [{s}]")).unwrap_or_default(),
            ident
                .as_ref()
                .map(|s| format!(" id={s}"))
                .unwrap_or_default(),
            title
                .as_ref()
                .map(|s| format!(" title=«{}»", short(s)))
                .unwrap_or_default(),
            desc.as_ref()
                .map(|s| format!(" desc=«{}»", short(s)))
                .unwrap_or_default(),
            value
                .as_ref()
                .map(|s| format!(" value=«{}»", short(s)))
                .unwrap_or_default(),
            if acts.is_empty() {
                String::new()
            } else {
                format!(
                    " actions={:?}",
                    acts.iter().map(|a| action_label(a)).collect::<Vec<_>>()
                )
            },
        );
        if let Some(v) = value {
            match group {
                Some(g) => groups[g].push(v),
                None => loose.push(v),
            }
        }
        if sub
            .as_deref()
            .is_some_and(|s| s.starts_with("AXNotificationCenter"))
        {
            groups.push(Vec::new());
            group = Some(groups.len() - 1);
        }
        let label = title.clone().or(desc.clone());
        if role == "AXButton" && acts.iter().any(|a| a == "AXPress") {
            if let Some(l) = &label {
                pressable.push(Pressable {
                    label: l.clone(),
                    el: el.clone(),
                    action: "AXPress".into(),
                });
            }
        }
        for a in acts.iter().filter(|a| a.starts_with("Name:")) {
            pressable.push(Pressable {
                label: action_label(a).to_string(),
                el: el.clone(),
                action: a.clone(),
            });
        }
        if depth < MAX_DEPTH {
            for c in children(&el).into_iter().rev() {
                stack.push((c, depth + 1, group));
            }
        }
    }
    groups.retain(|g| !g.is_empty());
    println!("  read {n} nodes in {:?}", t.elapsed());
    for b in ifa_screen::banners_from_window(&loose, &groups) {
        println!(
            "  shipped parse -> app «{}» title {:?} subtitle {:?} body {:?}",
            b.app_name, b.title, b.subtitle, b.body
        );
    }
    println!(
        "  pressable: {:?}",
        pressable
            .iter()
            .map(|p| (&p.label, action_label(&p.action)))
            .collect::<Vec<_>>()
    );
    if let Some(Some(word)) = PRESS.get() {
        let w = word.to_lowercase();
        if let Some(p) = pressable
            .iter()
            .find(|p| p.label.to_lowercase().contains(&w))
        {
            // SAFETY: element and action name from this tree.
            let err = unsafe { p.el.perform_action(&CFString::from_str(&p.action)) };
            println!(
                "  PRESSED «{}» via {} -> {:?} at {} ms",
                p.label,
                action_label(&p.action),
                err,
                ms()
            );
        }
    }
}

unsafe extern "C-unwind" fn callback(
    _o: NonNull<AXObserver>,
    element: NonNull<AXUIElement>,
    notification: NonNull<CFString>,
    refcon: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: valid during the call; refcon is a leaked String.
        let (el, note, app) = unsafe {
            (
                element.as_ref(),
                notification.as_ref(),
                &*(refcon as *const String),
            )
        };
        let role = str_attr(el, "AXRole").unwrap_or_default();
        let sub = str_attr(el, "AXSubrole").unwrap_or_default();
        if note.to_string() == "AXCreated"
            && role != "AXWindow"
            && !sub.starts_with("AXNotificationCenter")
        {
            return;
        }
        println!("\n[{} ms] {} {note} role {role} subrole {sub}", ms(), app);
        dump(el);
    }));
}

fn pid_of(bundle: &str) -> Option<i32> {
    let apps =
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle));
    apps.to_vec()
        .into_iter()
        .map(|a| a.processIdentifier())
        .find(|p| *p > 0)
}

fn observe(bundle: &str, created: bool, keep: &mut Vec<CFRetained<AXObserver>>) {
    let Some(pid) = pid_of(bundle) else {
        println!("{bundle}: not running (start it, then rerun)");
        return;
    };
    let mut raw: *mut AXObserver = ptr::null_mut();
    // SAFETY: valid callback and out pointer.
    let err = unsafe { AXObserver::create(pid, Some(callback), NonNull::from(&mut raw)) };
    let Some(o) = NonNull::new(raw).filter(|_| err == AXError::Success) else {
        println!("{bundle}: observer failed {err:?}");
        return;
    };
    // SAFETY: create rule.
    let observer = unsafe { CFRetained::from_raw(o) };
    // SAFETY: application element of another process, read only.
    let app = unsafe { AXUIElement::new_application(pid) };
    let refcon = Box::leak(Box::new(bundle.to_string())) as *mut String as *mut c_void;
    let mut names = vec!["AXWindowCreated"];
    if created {
        names.push("AXCreated");
    }
    for name in names {
        // SAFETY: refcon lives forever.
        let err = unsafe { observer.add_notification(&app, &CFString::from_str(name), refcon) };
        println!("{bundle} (pid {pid}): {name} -> {err:?}");
    }
    // SAFETY: observer source; framework constant.
    unsafe {
        CFRunLoop::current()
            .unwrap()
            .add_source(Some(&observer.run_loop_source()), kCFRunLoopDefaultMode);
    }
    keep.push(observer);
}

pub fn main() {
    START.set(Instant::now()).unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let created = args.iter().any(|a| a == "--created");
    let press = args
        .iter()
        .position(|a| a == "--press")
        .and_then(|i| args.get(i + 1))
        .cloned();
    PRESS.set(press).unwrap();
    if args.iter().any(|a| a == "--mic") {
        // Prompt-free: reads CoreAudio process objects, never opens a microphone.
        let t = Instant::now();
        let v = ifa_platform::default_signals().quiet().mic_in_use_by_other;
        println!("microphone in use by another app: {v:?} (read in {:?})", t.elapsed());
        return;
    }
    // SAFETY: state read, no prompt.
    if !unsafe { AXIsProcessTrusted() } {
        eprintln!("Accessibility not granted to this terminal: nothing observed (no prompt).");
        std::process::exit(2);
    }
    let mut bundles = vec![NOTIFICATION_CENTER.to_string()];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--app" {
            bundles.extend(it.next().cloned());
        }
    }
    let mut keep = Vec::new();
    for b in &bundles {
        observe(b, created, &mut keep);
    }
    std::thread::spawn(|| {
        let mut line = String::new();
        while std::io::stdin().read_line(&mut line).is_ok() {
            println!("[{} ms] RING MARK (Enter)", ms());
            line.clear();
        }
    });
    std::thread::spawn(|| {
        let signals = ifa_platform::default_signals();
        let mut last = None;
        loop {
            let now = signals.quiet().mic_in_use_by_other;
            if now != last {
                println!("[{} ms] microphone in use by another app: {now:?}", ms());
                last = now;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    println!("watching; place the calls now (Ctrl+C to end)");
    loop {
        // SAFETY: framework constant.
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 1.0, false);
    }
}
