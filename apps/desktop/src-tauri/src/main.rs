// Pas de console supplémentaire sous Windows en version distribuée.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    ifa_desktop_lib::run()
}
