//! Notification toasts through UI Automation (step 12, Task D3): a `WindowOpened` event handler on
//! the desktop, on its own COM thread, reads each new shell notification window (class
//! `Windows.UI.Core.CoreWindow`, named « Nouvelle notification » / « New notification ») with the
//! shared banner reader, and keeps the buttons of the last few toasts for a later press (a call
//! answered by voice). No permission on Windows, no prompt; nothing runs before `start`.
//! Unpackaged apps cannot use `UserNotificationListener` (package identity and its own consent
//! prompt): UI Automation is the prompt-free way. Compiled by CI, verified by the owner.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use ::windows::core::{implement, Interface, Ref};
use ::windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use ::windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationEventHandler,
    IUIAutomationEventHandler_Impl, IUIAutomationInvokePattern, IUIAutomationTreeWalker,
    TreeScope_Subtree, UIA_ButtonControlTypeId, UIA_InvokePatternId, UIA_TextControlTypeId,
    UIA_Window_WindowOpenedEventId, UIA_EVENT_ID, UIA_E_ELEMENTNOTAVAILABLE,
};

use crate::banners::{Banner, BannerWatch, BANNER_READ_BUDGET_MS};
use crate::calls::{read_banner_window, BannerNode, BannerRead, BannerToken, NodeKind, Press};
use crate::interrupt::WatchGuard;
use crate::{Result, ScreenError};

/// Window class of the shell's notification toasts.
const TOAST_CLASS: &str = "Windows.UI.Core.CoreWindow";
/// Toasts whose buttons are kept for a later press.
const MAX_HELD: usize = 4;

fn failed(what: &str) -> ScreenError {
    ScreenError::Failed(format!("observation des notifications impossible : {what}"))
}

/// One toast element and the walker that lists its children.
#[derive(Clone)]
struct UiaNode {
    el: IUIAutomationElement,
    walker: IUIAutomationTreeWalker,
}

impl BannerNode for UiaNode {
    fn kind(&self) -> NodeKind {
        // SAFETY: COM call on a live element (multithreaded apartment).
        match unsafe { self.el.CurrentControlType() } {
            Ok(t) if t == UIA_TextControlTypeId => NodeKind::Text,
            Ok(t) if t == UIA_ButtonControlTypeId => NodeKind::Button,
            _ => NodeKind::Other,
        }
    }

    fn text(&self) -> Option<String> {
        // SAFETY: as above.
        unsafe { self.el.CurrentName() }.ok().map(|b| b.to_string())
    }

    fn label(&self) -> Option<String> {
        self.text()
    }

    fn custom_actions(&self) -> Vec<String> {
        Vec::new()
    }

    fn children(&self) -> Vec<Self> {
        let mut out = Vec::new();
        // SAFETY: COM calls on live elements.
        let mut next = unsafe { self.walker.GetFirstChildElement(&self.el) }.ok();
        while let Some(el) = next {
            next = unsafe { self.walker.GetNextSiblingElement(&el) }.ok();
            out.push(UiaNode {
                el,
                walker: self.walker.clone(),
            });
        }
        out
    }
}

struct Held {
    token: u64,
    presses: Vec<Press<UiaNode>>,
}

// SAFETY: UI Automation client objects live in the multithreaded apartment and may be called
// from any thread of it (`press` joins it first).
unsafe impl Send for Held {}

#[derive(Default)]
struct Presses {
    next: AtomicU64,
    held: Mutex<VecDeque<Held>>,
}

#[derive(Default, Clone)]
pub(crate) struct ToastWatch {
    presses: Arc<Presses>,
}

impl std::fmt::Debug for ToastWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ToastWatch")
    }
}

#[implement(IUIAutomationEventHandler)]
struct Handler {
    on: Box<dyn Fn(BannerRead) + Send + Sync>,
    presses: Arc<Presses>,
    walker: IUIAutomationTreeWalker,
}

impl IUIAutomationEventHandler_Impl for Handler_Impl {
    fn HandleAutomationEvent(
        &self,
        sender: Ref<IUIAutomationElement>,
        _event: UIA_EVENT_ID,
    ) -> ::windows::core::Result<()> {
        let Some(window) = sender.as_ref() else {
            return Ok(());
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.read(window)));
        Ok(())
    }
}

impl Handler {
    fn read(&self, window: &IUIAutomationElement) {
        // SAFETY: COM calls on a live element.
        let class = unsafe { window.CurrentClassName() }.map(|b| b.to_string());
        let name = unsafe { window.CurrentName() }.map(|b| b.to_string());
        let toast = class.is_ok_and(|c| c == TOAST_CLASS)
            && name.is_ok_and(|n| n.to_lowercase().contains("notification"));
        if !toast {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(BANNER_READ_BUDGET_MS);
        let root = UiaNode {
            el: window.clone(),
            walker: self.walker.clone(),
        };
        let Some(parts) = read_banner_window(root, &|| Instant::now() >= deadline) else {
            return;
        };
        for part in parts {
            let (controls, presses): (Vec<_>, Vec<_>) = part.controls.into_iter().unzip();
            let token = (!presses.is_empty()).then(|| {
                let token = self.presses.next.fetch_add(1, Ordering::SeqCst) + 1;
                let mut held = self.presses.held.lock().unwrap_or_else(|e| e.into_inner());
                if held.len() >= MAX_HELD {
                    held.pop_front();
                }
                held.push_back(Held { token, presses });
                BannerToken(token)
            });
            (self.on)(BannerRead {
                banner: part.banner,
                controls,
                token,
            });
        }
    }
}

/// Runs the handler on this thread's apartment until `stop` ends.
fn run(
    on: Box<dyn Fn(BannerRead) + Send + Sync>,
    presses: Arc<Presses>,
    ready: mpsc::Sender<Result<()>>,
    stop: mpsc::Receiver<()>,
) {
    // SAFETY: COM initialisation and calls on this thread, undone before it ends.
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            let _ = ready.send(Err(failed("COM")));
            return;
        }
        let setup = || -> ::windows::core::Result<(IUIAutomation, IUIAutomationElement, IUIAutomationEventHandler)> {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let root = uia.GetRootElement()?;
            let walker = uia.ControlViewWalker()?;
            let handler: IUIAutomationEventHandler = Handler {
                on,
                presses,
                walker,
            }
            .into();
            uia.AddAutomationEventHandler(
                UIA_Window_WindowOpenedEventId,
                &root,
                TreeScope_Subtree,
                None,
                &handler,
            )?;
            Ok((uia, root, handler))
        };
        match setup() {
            Ok((uia, root, handler)) => {
                if ready.send(Ok(())).is_ok() {
                    // Ends when the guard drops the sender.
                    let _ = stop.recv();
                }
                let _ = uia.RemoveAutomationEventHandler(
                    UIA_Window_WindowOpenedEventId,
                    &root,
                    &handler,
                );
            }
            Err(_) => {
                let _ = ready.send(Err(failed("UI Automation")));
            }
        }
        CoUninitialize();
    }
}

impl BannerWatch for ToastWatch {
    fn start(
        &self,
        on: Box<dyn Fn(Banner) + Send + Sync>,
        ended: Box<dyn Fn() + Send + Sync>,
    ) -> Result<WatchGuard> {
        self.start_reads(Box::new(move |r| on(r.banner)), ended)
    }

    /// `ended` is never called: the desktop root outlives Explorer restarts.
    fn start_reads(
        &self,
        on: Box<dyn Fn(BannerRead) + Send + Sync>,
        _ended: Box<dyn Fn() + Send + Sync>,
    ) -> Result<WatchGuard> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let presses = Arc::clone(&self.presses);
        std::thread::Builder::new()
            .name("ifa-notifications".into())
            .spawn(move || run(on, presses, ready_tx, stop_rx))
            .map_err(|_| failed("fil"))?;
        ready_rx.recv().map_err(|_| failed("fil"))??;
        Ok(WatchGuard::new(move || drop(stop_tx)))
    }

    fn press(&self, token: BannerToken, control: usize) -> Result<()> {
        let node = {
            let mut held = self.presses.held.lock().unwrap_or_else(|e| e.into_inner());
            let at = held
                .iter()
                .position(|h| h.token == token.0)
                .ok_or(ScreenError::StaleSnapshot)?;
            let node = match held[at].presses.get(control) {
                Some(Press::Default(n) | Press::Action(n, _)) => n.clone(),
                None => return Err(ScreenError::InvalidInput("contrôle inconnu".into())),
            };
            // A toast is pressed once.
            held.remove(at);
            node
        };
        // SAFETY: joins the multithreaded apartment for these calls, left after them.
        unsafe {
            let joined = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let result = node
                .el
                .GetCurrentPattern(UIA_InvokePatternId)
                .and_then(|p| p.cast::<IUIAutomationInvokePattern>())
                .and_then(|p| p.Invoke());
            if joined {
                CoUninitialize();
            }
            result.map_err(|e| {
                if e.code().0 as u32 == UIA_E_ELEMENTNOTAVAILABLE {
                    ScreenError::StaleSnapshot
                } else {
                    failed("pression")
                }
            })
        }
    }
}
