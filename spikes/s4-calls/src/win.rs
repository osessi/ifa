//! OWNER-RUN ONLY (Windows 10/11): `s4-calls-spike [--press WORD]`. Polls the desktop's
//! top-level windows every 250 ms through UI Automation, and for each new toast host window
//! (class `Windows.UI.Core.CoreWindow`, the shell's « New notification » window) dumps its
//! control tree (control type, name, automation id, class) and its invokable buttons. With
//! `--press`, invokes the first button whose name contains WORD. Type-checked from the Mac
//! (`cargo check --target x86_64-pc-windows-msvc`). D3 would use a WindowOpened event handler
//! instead of the poll.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationTreeWalker, TreeScope_Children, UIA_ButtonControlTypeId, UIA_ClassNamePropertyId,
    UIA_InvokePatternId,
};

const TOAST_CLASS: &str = "Windows.UI.Core.CoreWindow";
const MAX_DEPTH: usize = 12;
const MAX_NODES: usize = 300;

fn dump(walker: &IUIAutomationTreeWalker, root: &IUIAutomationElement, press: Option<&str>) {
    let mut stack = vec![(root.clone(), 0usize)];
    let mut buttons: Vec<(String, IUIAutomationElement)> = Vec::new();
    let mut n = 0;
    while let Some((el, depth)) = stack.pop() {
        n += 1;
        if n > MAX_NODES {
            println!("  … cut at {MAX_NODES} nodes");
            break;
        }
        // SAFETY: COM calls on a live element.
        unsafe {
            let ct = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
            let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
            let id = el
                .CurrentAutomationId()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let class = el
                .CurrentClassName()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let name: String = name.chars().take(80).collect();
            println!(
                "  {}type {ct} name «{name}» id «{id}» class «{class}»",
                "  ".repeat(depth)
            );
            if ct == UIA_ButtonControlTypeId.0 {
                buttons.push((name, el.clone()));
            }
            if depth < MAX_DEPTH {
                let mut kids = Vec::new();
                let mut c = walker.GetFirstChildElement(&el).ok();
                while let Some(k) = c {
                    c = walker.GetNextSiblingElement(&k).ok();
                    kids.push(k);
                }
                stack.extend(kids.into_iter().rev().map(|k| (k, depth + 1)));
            }
        }
    }
    println!(
        "  buttons: {:?}",
        buttons.iter().map(|(n, _)| n).collect::<Vec<_>>()
    );
    if let Some(w) = press.map(str::to_lowercase) {
        if let Some((name, el)) = buttons.iter().find(|(n, _)| n.to_lowercase().contains(&w)) {
            // SAFETY: COM calls on a live element.
            let r = unsafe {
                el.GetCurrentPattern(UIA_InvokePatternId)
                    .and_then(|p| p.cast::<IUIAutomationInvokePattern>())
                    .and_then(|p| p.Invoke())
            };
            println!("  INVOKED «{name}» -> {r:?}");
        }
    }
}

pub fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let press = args
        .iter()
        .position(|a| a == "--press")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let start = Instant::now();
    // SAFETY: COM initialisation and calls on this thread.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .expect("COM");
        let uia: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).expect("UIA");
        let root = uia.GetRootElement().expect("root");
        let walker = uia.ControlViewWalker().expect("walker");
        let cond = uia
            .CreatePropertyCondition(UIA_ClassNamePropertyId, &VARIANT::from(TOAST_CLASS))
            .expect("condition");
        let mut seen = HashSet::new();
        println!("watching toast windows; place the calls now (Ctrl+C to end)");
        loop {
            if let Ok(all) = root.FindAll(TreeScope_Children, &cond) {
                for i in 0..all.Length().unwrap_or(0) {
                    let Ok(el) = all.GetElement(i) else { continue };
                    let key = el
                        .CurrentNativeWindowHandle()
                        .map(|h| h.0 as usize)
                        .unwrap_or(0);
                    let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                    if seen.insert((key, name.clone())) {
                        println!(
                            "\n[{} ms] toast host window «{name}» pid {:?}",
                            start.elapsed().as_millis(),
                            el.CurrentProcessId()
                        );
                        dump(&walker, &el, press.as_deref());
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}
