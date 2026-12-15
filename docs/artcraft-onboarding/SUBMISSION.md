# ArtCraft Community Onboarding Checklist

Everything required to list **APICraft** in ArtCraft Launcher (`getartcraft.com/launcher-catalog.toml`).

## 1. Prerequisites in `jayll1303/APICraft`

- [x] Pure safe Rust (`unsafe_code = "forbid"`), dual-licensed `MIT OR Apache-2.0`.
- [x] Shared engine command catalog across GUI, `apicraft-cli`, JSON control channel, and MCP server.
- [x] App icon (`assets/brand/apicraft-128.png`, SHA-256 `6d040c9df68d06be0eb38666621982b5f409ffe607a85268a1de138d306a263f`).
- [x] Native packaging in `.github/workflows/release.yml` with ArtCraft Launcher asset names + `SHA256SUMS.txt`:
  - `apicraft-<version>-linux-x86_64.AppImage`
  - `apicraft-<version>-linux-x86_64.deb`
  - `apicraft-<version>-linux-x86_64.tar.gz`
  - `apicraft-<version>-windows-x64.msi`
  - `apicraft-<version>-windows-x64-portable.zip`
  - `apicraft-<version>-macos-universal.dmg`
  - `apicraft-cli-<version>-macos-universal.zip`
  - `SHA256SUMS.txt`
- [ ] Published GitHub Release (`v0.1.1` or newer) with all assets and `SHA256SUMS.txt` attached.

## 2. PR #1 — `storytold/craft-launcher` *(merge first)*

1. Fork `storytold/craft-launcher`.
2. Append the matching line from [`i18n-taglines.tsv`](./i18n-taglines.tsv) to each of the 14 locale files in `crates/ui-egui/src/i18n/*.tsv`.
3. Add APICraft to the community apps list in `README.md` and `docs/install-sources.md` (`https://github.com/jayll1303/APICraft/releases`).
4. Open a PR titled: `feat(catalog): onboard APICraft as a community app`.

## 3. PR #2 — `storytold/craft-launcher-assets` *(merge after PR #1)*

1. Fork `storytold/craft-launcher-assets`.
2. Copy `assets/brand/apicraft-128.png` to:
   `app-icons/apicraft-6d040c9df68d06be0eb38666621982b5f409ffe607a85268a1de138d306a263f.png`
3. Copy [`LICENSE-APICraft-Icon.txt`](./LICENSE-APICraft-Icon.txt) to `app-icons/LICENSE-APICraft-Icon.txt` and add an attribution entry in `app-icons/ATTRIBUTION.md`.
4. Append [`catalog-entry.toml`](./catalog-entry.toml) to `catalog.toml`.
5. Open a PR titled: `feat(catalog): onboard APICraft as a community app`, linking PR #1.

## 4. Maintainer Review

- Introduce APICraft in the ArtCraft Discord (`https://discord.gg/artcraft`) and link both PRs for maintainer review.
- Note: without an Apple Developer ID (`mac_team = None`), ArtCraft Launcher will support one-click install/update on Linux and Windows and open-if-present on macOS (same as MailCraft and NoteCraft).
