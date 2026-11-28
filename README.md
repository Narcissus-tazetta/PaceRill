# PaceRill

**Big uploads, without the lag.**

**English** · [日本語](README.ja.md)

PaceRill is a macOS menu bar app that keeps downloads, web pages, apps and calls responsive while a large upload runs. It watches the delay to your router and slows uploads (and large downloads) only as much as your network needs, using the pf and dummynet built into macOS. It works for every app, with no VPN or proxy.

Website: https://pacerill.prason.dev

## Install

Requires macOS 26 or later. Builds are universal; only Apple Silicon has been tested.

```sh
sudo sh -c "$(curl -fsSL https://github.com/Narcissus-tazetta/PaceRill/releases/latest/download/install.sh)"
```

The installer explains what it installs and asks whether to install and whether to share usage data. It puts:

- `PaceRill.app` in `/Applications`, owned by you so updates need no password, started at login (`~/Library/LaunchAgents/com.pacerill.ui.plist`)
- the background service `pacerilld` in `/usr/local/libexec/pacerill/`, running as root (`/Library/LaunchDaemons/com.pacerill.pacerilld.plist`)

PaceRill is ad-hoc signed and not notarized. Files downloaded with curl are not quarantined, so macOS does not block them.

## Using it

The router icon in the menu bar opens the menu:

- the mode (Automatic, Off, or a fixed limit), the current limit, upload and download rates, the delay compared with the idle baseline, and a 5-minute graph
- **Share Usage Data**: on or off, with the time of the last report
- **Check for Updates…**: the app updates with [Sparkle](https://sparkle-project.org); each update is verified with an EdDSA signature
- **Uninstall PaceRill…**

The menu follows your Mac's language (English or Japanese).

## Usage data

Only if you agree during installation, and you can turn it off at any time from the menu.

- Once a day, a summary of the day's measurements is sent: delays to the router and the provider's first device, traffic volume, the limit PaceRill chose, Wi-Fi channel, signal strength and the number of nearby networks, names of uploading apps (uncommon apps are replaced by a code), power state, Mac model and macOS version.
- Never sent: what you send or receive, sites you visit, Wi-Fi names, IP or MAC addresses.
- While sharing is on, about 1 in 10 large uploads and downloads is left uncontrolled to compare with and without PaceRill. The menu shows when this happens. With sharing off, everything is controlled.

## Uninstall

Choose **Uninstall PaceRill…** in the menu, or run:

```sh
sudo sh /usr/local/libexec/pacerill/uninstall.sh
```

## Build from source

Needs Xcode 26 or later and Rust (stable).

```sh
dist/public/build-app.sh            # dist/public/out/PaceRill.app, updates off
swift test --package-path pacerill-app
cargo test -p pacerilld
```

| Folder | Contents |
| --- | --- |
| `pacerilld/` | The service (Rust): pf/dummynet control, automatic limit, observation |
| `pacerill-app/` | The menu bar app (Swift, AppKit) |
| `dist/public/` | App bundle, release zip, installer and uninstaller; release steps in [dist/public/README.md](dist/public/README.md) |
| `worker/` | Cloudflare Worker that receives usage data |
| `site/` | The website (SvelteKit) |

## License

[MIT](LICENSE). The menu bar icon is Material Symbols "router" (Apache License 2.0, Google).
