# Releasing Ifa and turning on in-app updates

Ifa checks for a new version once a day (never in the first ten minutes after launch) and
installs it only when the owner clicks « Installer » in the band or in « Réglages › À propos ».
The code is in `apps/desktop/src-tauri/src/updates.rs` and `apps/desktop/src/updates/`.

**Updates are off in the repository.** `plugins.updater` in
`apps/desktop/src-tauri/tauri.conf.json` ships with an empty `pubkey` and no `endpoints`; while
either is missing (or an endpoint is not `https`, or `IFA_DEMO=1`), Ifa never makes an update
request. The test `updates::tests::shipped_config_is_off_and_safe` keeps it that way and refuses
the dangerous switches (`dangerousInsecureTransportProtocol`, `dangerousAcceptInvalidCerts`,
`dangerousAcceptInvalidHostnames`, `allowDowngrades`).

## What protects an update

- Every update archive is signed with the project's private key; `tauri-plugin-updater` (pinned
  `=2.14.0`) verifies the minisign signature against the public key built into Ifa before
  anything is installed. A bad or missing signature shows « Le téléchargement ne portait pas la
  signature d’Ifa : rien n’a été installé. » and installs nothing.
- `requireSignedVersion: true`: the signature must carry the version it was signed for, so a
  tampered `latest.json` cannot pair a new version number with an older signed archive. This
  needs a Tauri CLI that writes the version into the signature (`tauri signer sign
  --app-version`, set by `tauri build`): `@tauri-apps/cli` is pinned to `2.12.3` in
  `apps/desktop/package.json`; never build a release with an older CLI (its `.sig` files are
  refused with `MissingSignedVersion`). Ifa also installs only the version it showed the owner.
- Ifa only contacts `https` endpoints and refuses a download address that is not `https`.

## Owner tasks (once, before the first public release)

1. **Generate the signing key pair** on your own machine, outside the repository:

   ```sh
   pnpm --filter @ifa/desktop tauri signer generate -w ~/.tauri/ifa.key
   ```

   Keep `~/.tauri/ifa.key` and its password in your password manager and in one offline backup.
   Never commit it, never paste it into an issue or a log. Losing it means existing installs can
   no longer be updated (they would need a manual download).

2. **Put the public key and the endpoint in `apps/desktop/src-tauri/tauri.conf.json`:**

   ```json
   "plugins": {
     "updater": {
       "pubkey": "<contents of ~/.tauri/ifa.key.pub>",
       "endpoints": ["https://github.com/<owner>/ifa/releases/latest/download/latest.json"],
       "requireSignedVersion": true
     }
   }
   ```

   and set `"createUpdaterArtifacts": true` under `bundle` (the test above requires it once a key
   is set). It stays `false` until then because `tauri build` refuses to bundle updater artifacts
   without the private key.

3. **Developer ID and notarisation (macOS).** Sign the app with a « Developer ID Application »
   certificate and notarise it, or Gatekeeper blocks the updated app. Set, in the shell that
   runs the release build only: `APPLE_SIGNING_IDENTITY`, and either `APPLE_ID` +
   `APPLE_PASSWORD` (app-specific password) + `APPLE_TEAM_ID`, or `APPLE_API_KEY` +
   `APPLE_API_ISSUER` + `APPLE_API_KEY_PATH`. Windows: sign the installer with a code-signing
   certificate (`bundle.windows.certificateThumbprint` or `signCommand`) so SmartScreen accepts
   it.

## Each release

1. Bump the version in `apps/desktop/src-tauri/tauri.conf.json`, `apps/desktop/src-tauri/Cargo.toml`
   and `apps/desktop/package.json` (the same number everywhere).
2. Add the version's notes at the top of `apps/desktop/src/updates/notes.fr.json` (French, « vous »,
   one `icon`, `title`, `text` per item; icons from `NOTE_ICONS` in `WhatsNew.tsx`). A test fails if
   the running version has no notes. After the update, « Quoi de neuf » opens once with the notes
   of every version since the one the owner last saw.
3. Build on each platform with the private key in the environment of that shell only:

   ```sh
   export TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/ifa.key)"
   export TAURI_SIGNING_PRIVATE_KEY_PASSWORD='…'
   pnpm --filter @ifa/desktop bundle
   ```

   The bundle folder then holds, next to the installers, the update archives and their `.sig`
   files: `Ifa.app.tar.gz` (+ `.sig`) on macOS, the NSIS `-setup.exe` (+ `.sig`) on Windows.
   Build macOS twice (Intel `x86_64-apple-darwin` and Apple Silicon `aarch64-apple-darwin`) or
   once as a universal binary.

   Check that every `.sig` is bound to the release's version (its trusted comment must name it;
   if it does not, the CLI is too old and every installed Ifa will refuse the update):

   ```sh
   pnpm --filter @ifa/desktop tauri --version        # tauri-cli 2.12.3
   base64 -d < Ifa.app.tar.gz.sig | grep 'trusted comment'   # must contain 0.2.0
   ```
4. **Write `latest.json`** and upload it with the archives to the GitHub release (the endpoint
   above always serves the latest release's copy):

   ```json
   {
     "version": "0.2.0",
     "notes": "Voir « Quoi de neuf » dans Ifa.",
     "pub_date": "2026-11-01T12:00:00Z",
     "platforms": {
       "darwin-x86_64":  { "url": "https://github.com/<owner>/ifa/releases/download/v0.2.0/Ifa_x64.app.tar.gz",     "signature": "<contents of the .sig>" },
       "darwin-aarch64": { "url": "https://github.com/<owner>/ifa/releases/download/v0.2.0/Ifa_aarch64.app.tar.gz", "signature": "<contents of the .sig>" },
       "windows-x86_64": { "url": "https://github.com/<owner>/ifa/releases/download/v0.2.0/Ifa_0.2.0_x64-setup.exe", "signature": "<contents of the .sig>" }
     }
   }
   ```

   Every `url` must be `https`. The `signature` is the text of the `.sig` file, not a path.
5. Check on a machine running the previous version: « Rechercher des mises à jour » finds it, the
   band offers it, « Installer » restarts into the new version, and « Quoi de neuf » opens once.
   During a meeting recording or a dictation, « Installer » waits (the band says so) and Ifa
   restarts only once they end.
