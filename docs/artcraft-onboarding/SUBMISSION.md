# ArtCraft Community App Submission Guide

Everything prepared to submit **APICraft** as an ArtCraft community app via the **ArtCraft submission form** at <https://getartcraft.com/beta>, with a follow-up on Discord.

## 1. Ready Assets in This Repo

- **App Icon (PNG / SVG / ICO):**
  - `assets/brand/apicraft-128.png` (`128×128`, SHA-256 `6d040c9df68d06be0eb38666621982b5f409ffe607a85268a1de138d306a263f`)
  - `assets/brand/apicraft-256.png` (`256×256`)
  - `assets/brand/apicraft-512.png` (`512×512`)
  - `assets/brand/apicraft.svg` (vector source)
  - `assets/brand/apicraft.ico` (Windows icon)
  - Icon license: [`LICENSE-APICraft-Icon.txt`](./LICENSE-APICraft-Icon.txt) (MIT)
- **App Screenshots:**
  - `docs/screenshots/apicraft-workbench.png` (high-res PNG for README / GitHub)
  - `docs/screenshots/apicraft-workbench.jpg` (`1200×750` 8:5 JPEG, stripped metadata, `< 150 KB` — matches ArtCraft Launcher's screenshot spec)
- **Metadata & Translations (ready to paste if requested):**
  - [`catalog-entry.toml`](./catalog-entry.toml) — `[[apps]]` block (`kind = "community"`, `bundle = "dev.jayll1303.apicraft"`, `color`, `ink_dark`, `ink_light`, `details`).
  - [`i18n-taglines.tsv`](./i18n-taglines.tsv) — 14-language localized taglines.
- **Native Releases + `SHA256SUMS.txt`:**
  - `apicraft-<version>-linux-x86_64.AppImage`
  - `apicraft-<version>-linux-x86_64.deb`
  - `apicraft-<version>-linux-x86_64.tar.gz`
  - `apicraft-<version>-windows-x64.msi`
  - `apicraft-<version>-windows-x64-portable.zip`
  - `apicraft-<version>-macos-universal.dmg` & `apicraft-cli-<version>-macos-universal.zip`
  - `SHA256SUMS.txt`

## 2. Submission Form Fields

The form at <https://getartcraft.com/beta> has five fields:

- **App name:** `APICraft`
- **Email:** the owner's contact address, typed in when submitting. Do not write it in this repository.
- **Repo:** `https://github.com/jayll1303/APICraft`
- **Description:**
  > A fast, local-first, Git-friendly API client written from scratch in pure Rust. Collections, requests, and environments live as plain-text `.bru` files on your disk with no cloud account and no Electron overhead. Send HTTP/HTTPS and GraphQL requests, run assertions and Rhai scripts, and drive every action from the desktop app, CLI, JSON control channel, or MCP server.
- **Website:** `https://github.com/jayll1303/APICraft`

Other details, for Discord or if a maintainer asks:

- **App ID / Bundle ID:** `dev.jayll1303.apicraft`
- **Publisher:** `jayll1303`
- **Category:** `Developer Tools`
- **Tagline:** `Local-first, Git-friendly API client`
- **Headline:** `Your API collections as plain .bru files, built in pure Rust.`
- **Releases:** `https://github.com/jayll1303/APICraft/releases`
- **License:** `MIT OR Apache-2.0`
- **Platforms:** `Linux, Windows, macOS` *(macOS and Windows files are unsigned; macOS is open-only until Developer ID signed)*
- **Logo / Icon:** `assets/brand/apicraft-256.png` (or `apicraft-128.png`)
- **Screenshot:** `docs/screenshots/apicraft-workbench.jpg` (`1200×750`)

## 3. Submit via Form + Discord

1. Confirm the latest GitHub Release (`https://github.com/jayll1303/APICraft/releases`) has installers and `SHA256SUMS.txt` attached.
2. Fill out the form at <https://getartcraft.com/beta> with the five fields above.
3. Follow up in the ArtCraft Discord (`https://discord.gg/artcraft`) with a short intro, the logo and screenshot, and a link to the repo/release for maintainer review.
