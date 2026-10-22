# Tap spike (throwaway)

Prototype for knock-pattern detection, outside the Cargo workspace and never shipped; numbers and verdicts are in `docs/spikes/2026-10-taps.md`. `cargo run --release --manifest-path spikes/taps/Cargo.toml -- bench` generates the synthetic fixtures in memory, grid-searches the detector and prints the bench table; `-- eval` benches only the chosen parameters (`CHOSEN` in `src/main.rs`); `-- side` benches left/right (GCC-PHAT); `-- synth [dir]` writes sample WAVs and `labels.json` files (default `~/Library/Caches/ifa-build/tap-fixtures/synthetic/`); `-- detect <wav>` runs the chosen parameters on a recording. Owner-run only (they touch real hardware): `--features hw --bin probe_devices` (lists inputs, no stream opened), `--bin probe_accel [-- --read]` (Apple Silicon motion sensor) and `--features hw --bin record -- <label> <seconds>` (opens the microphone, so macOS asks for permission).

## What shipped differs (see `crates/ifa-taps`)

The shipped detector (`crates/ifa-taps`, step 9 Task 2) started from this spike and changed three things, which removed the single-slam false patterns (12 per hour here, 0 shipped):

1. The decay after a knock is judged over 8 ms (4 blocks of 2 ms): the window's maximum below −20 dB of the peak, or its mean below twice the floor. A low partial's zero crossings no longer read as a decay.
2. The peak time counts only a doubling of energy (within 3 dB), so a knock whose partials beat slightly later stays impulsive.
3. A non-knock onset just before a group's first knock suppresses the group (lead-in rule), as one inside the group already did.

Left/right shipped as here (GCC-PHAT in the 150–7000 Hz band, peak ratio and coherence tests) and is calibrated by three knocks on the owner's left (the settings' « Apprendre la gauche »). The spike code itself is left as it was run; its numbers stay in `docs/spikes/2026-10-taps.md`.
