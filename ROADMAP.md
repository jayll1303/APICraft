# APICraft Roadmap

- [x] **M0 — Workspace & standards**: Rust workspace, lints, `xtask layers`, `craft-app.json`.
- [x] **M1 — `.bru` core**: clean-room parser and writer, interpolation, collection loader.
- [x] **M2 — Execution & agent surface**: command-first engine, runner, assertions, CLI, MCP.
- [x] **M3 — Desktop workbench**: craft-libs app shell and theme, editors, response viewer,
      background runs, environments, runner and history.
- [x] **M4 — HTTPS, GraphQL & scripting**: rustls transport, GraphQL bodies, multipart, folder
      and collection settings, Rhai scripts and tests, JSON control channel.
- [ ] **M5 — ArtCraft onboarding**
  - [x] CI on Linux, macOS and Windows; release workflow with ArtCraft-compatible installers (`.AppImage`, `.deb`, `.tar.gz`, `.msi`, `-portable.zip`, universal `.dmg`) and `SHA256SUMS.txt`.
  - [x] Brand icon, Linux `.desktop`/metainfo, macOS `Info.plist`, Windows WiX MSI, and `docs/artcraft-onboarding/` catalog/i18n bundle.
  - [ ] Tagged release (`v0.1.1`) verified across all platforms.
  - [ ] Listing in the Craft launcher's community catalog (`storytold/craft-launcher` + `storytold/craft-launcher-assets` PRs and maintainer review).
- [ ] **Next**: cookies, HTTP/2, OAuth 2 flows, response search, import from other formats,
      dark/light switch inside the app, persisted window and recent-collection state.
