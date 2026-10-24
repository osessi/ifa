//! Read-only state: no clipboard content read, no event sent, no prompt.
#[cfg(target_os = "macos")]
fn main() {
    use objc2_app_kit::NSPasteboard;
    use s2_paste_spike::mac::*;
    let pb = NSPasteboard::generalPasteboard();
    println!("accessibility trusted: {}", ax_trusted());
    println!(
        "secure input active:   {} (holder pid {:?})",
        secure_input_active(),
        secure_input_pid()
    );
    println!("general changeCount:   {}", pb.changeCount());
    // 0 default (ask on programmatic read once privacy is enforced), 1 ask, 2 always allow, 3 deny.
    println!("general accessBehavior: {}", pb.accessBehavior().0);
}

#[cfg(not(target_os = "macos"))]
fn main() {}
