//! Owner tests for step 5 tasks on the real system. `#[ignore]`: run only by
//! `cargo test -p ifa-screen --test owner_tasks -- --ignored`. Nothing here asks the system
//! for a permission.

use ifa_screen::default_url_opener;

#[test]
#[ignore = "owner: opens https://example.com/ in the default browser"]
fn owner_open_url_default_browser() {
    if !cfg!(target_os = "macos") {
        return;
    }
    default_url_opener()
        .open("https://example.com/")
        .expect("the default browser opens example.com");
    println!("Check: example.com is open in the default browser, with no prompt.");
}
