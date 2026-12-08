# Public release

Releases are built by the `release` GitHub Actions workflow and distributed as an ad-hoc signed, non-notarized app in an unsigned installer package. The app updates with [Sparkle](https://sparkle-project.org); the daemon inside the app is signed with the same key so the installed daemon can replace itself.

## What a release produces

| Output | Purpose |
| --- | --- |
| `PaceRill-update-vX.Y.Z.zip` | The app with the daemon inside. Sparkle's update archive, not for people to open (they would get the app without the daemon) |
| `PaceRill.pkg` | The installer (English and Japanese pages, scripts in `pkg/scripts/`). Unversioned name, so `releases/latest/download/PaceRill.pkg` is always the newest. Gatekeeper rejects it until the user allows it in System Settings |
| `uninstall.sh` | The same uninstaller the app carries |
| `docs/appcast.xml` | Sparkle feed, committed to `main` and read from `raw.githubusercontent.com` |

Inside `PaceRill.app/Contents/Resources/`:

| File | Purpose |
| --- | --- |
| `pacerilld` | The daemon (universal, ad-hoc signed) |
| `pacerilld.manifest` | `{"version":"<pacerilld/Cargo.toml version>","sha256":"<hex of pacerilld>"}` |
| `pacerilld.manifest.sig` | Base64 Ed25519 signature of the manifest's bytes (`sign_update -p`), release builds only. Verifiable with ed25519-dalek against `SUPublicEDKey` |
| `com.pacerill.pacerilld.plist` | The LaunchDaemon the postinstall script puts in place (from `pacerilld/launchd/`) |
| `com.pacerill.ui.plist` | The LaunchAgent template (`__APP__`, `__LOG__`) |
| `uninstall.sh` | Run by the menu's Uninstall item with administrator privileges |

The app reads its feed from `SUFeedURL` and verifies updates against `SUPublicEDKey` (`sparkle-public-key.txt`). Both are written into `Info.plist` only by `build-app.sh X.Y.Z`; local builds have no update source and show the update item as off.

## One-time setup

1. **Sparkle key.** The private key lives in the login keychain under the account `pacerill`. Back it up outside the repository; losing it means existing installs can no longer receive updates.

    ```sh
    swift build --package-path pacerill-app      # fetches Sparkle's tools
    pacerill-app/.build/artifacts/sparkle/Sparkle/bin/generate_keys --account pacerill
    pacerill-app/.build/artifacts/sparkle/Sparkle/bin/generate_keys --account pacerill -p > dist/public/sparkle-public-key.txt
    pacerill-app/.build/artifacts/sparkle/Sparkle/bin/generate_keys --account pacerill -x ~/pacerill-sparkle-private.key
    ```

2. **Repository secret** `SPARKLE_PRIVATE_ED_KEY`: the contents of the exported private key file.

    ```sh
    gh secret set SPARKLE_PRIVATE_ED_KEY < ~/pacerill-sparkle-private.key
    ```

3. **Pages**: Settings → Pages → Source: GitHub Actions, custom domain `pacerill.prason.dev`, and a DNS `CNAME` record from `pacerill.prason.dev` to `narcissus-tazetta.github.io`.

## Releasing

1. Write `release-notes/vX.Y.Z.md`. It becomes the GitHub release body and the text of Sparkle's update dialog.
2. Run the **release** workflow (Actions → release → Run workflow) with the version.
3. The workflow tests, builds, signs the appcast, creates the GitHub release with the three files, and then commits `docs/appcast.xml`. The appcast is pushed last so that no client is pointed at an archive that does not exist yet. The workflow then starts the `pages` workflow, which rebuilds the website so that it shows the latest version.

The build number Sparkle compares is derived from the version (`major * 10000 + minor * 100 + patch`, see `derive_build_number.sh`); minor and patch must be 99 or less.

## Building and testing locally

```sh
dist/public/build-app.sh                  # local build, updates off
dist/public/package.sh X.Y.Z              # release files in dist/public/out/
dist/public/update-appcast.sh X.Y.Z       # signs with the keychain key and updates docs/appcast.xml
```

An end-to-end update test with a throwaway key and a local HTTP server:

```sh
export SPARKLE_FEED_URL=http://127.0.0.1:8765/appcast.xml
export SPARKLE_PUBLIC_KEY=<public key of the test key>
export SPARKLE_ED_KEY_FILE=<file with the base64 32-byte seed>
dist/public/package.sh 0.2.0     # unzip the app somewhere and keep it
dist/public/package.sh 0.2.1
DOWNLOAD_URL_PREFIX=http://127.0.0.1:8765/ APPCAST_PATH=/tmp/www/appcast.xml dist/public/update-appcast.sh 0.2.1
```

Serve the appcast and the 0.2.1 zip, then run the 0.2.0 app. Sparkle writes its settings into the `com.pacerill.ui` defaults domain, shared with installed copies: delete the `SU*` keys afterwards.

`ARCH_MODE=native` builds for this Mac only, and `PACERILLD_BIN` uses an existing daemon binary instead of building one.
