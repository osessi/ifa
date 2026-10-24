# S1 system-audio spike (throwaway)

A standalone Cargo package (it has its own empty `[workspace]`). It is never built by the Ifa workspace and never shipped. The verdict is in `docs/spikes/2026-10-step12-s1.md`. The probe prints only levels and metadata. It never writes audio.

Build output goes to `~/Library/Caches/ifa-build/s1-system-audio` (outside the iCloud-synced tree).

These two commands open no stream, so no permission prompt appears:

```sh
export CARGO_TARGET_DIR=~/Library/Caches/ifa-build/s1-system-audio
cargo run --release --manifest-path spikes/s1-system-audio/Cargo.toml -- info    # devices, tap symbols
cargo run --release --manifest-path spikes/s1-system-audio/Cargo.toml -- bench   # pipeline CPU, synthetic audio
```

The capture is for the owner only, because macOS asks for permission when it starts.

macOS: run it as an app, so the permission prompt carries the probe's own `NSAudioCaptureUsageDescription`:

```sh
spikes/s1-system-audio/bundle.sh
# play a YouTube video, then:
open -W --stdout ~/Library/Caches/ifa-build/s1-system-audio/run.txt \
     --stderr ~/Library/Caches/ifa-build/s1-system-audio/run.txt \
     ~/Library/Caches/ifa-build/s1-system-audio/S1Probe.app --args capture 20 --mic
cat ~/Library/Caches/ifa-build/s1-system-audio/run.txt
```

Windows (in a checkout, with the MSVC toolchain installed):

```sh
cargo run --release --manifest-path spikes/s1-system-audio/Cargo.toml -- capture 20 --mic
```
