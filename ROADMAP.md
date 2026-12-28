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
  - [ ] Tagged release (`v0.3.0`) verified across all platforms.
  - [ ] Listing in the Craft launcher's community catalog, through the [submission form](https://getartcraft.com/beta) and maintainer review.
- [x] **Workbench UX**: response search (Ctrl+F), in-app light/dark switch, saved panel widths
      and recent collections, drag and drop in the tree, Ctrl+K palette (issue #1).
- [x] **Agentic workbench** ([docs/agents.md](docs/agents.md)): agent policy and approvals,
      secret redaction and activity log, collection requests as MCP tools and resources,
      OpenAPI/Swagger import, response snapshots and diffs, suggested assertions.
- [x] **Cookies**: a jar per collection and environment, with viewing, clearing and an off switch
      in the app and the CLI (issue #9).
- [x] **Postman import**: collections and environments, with a report of what can run and what was
      left out (issue #10).
- [x] **Insomnia import**: exports of version 4 (JSON) and version 5 (YAML), with the same report
      (issue #10).
- [x] **Agent activity log**: which agent sent each request, what was blocked and why, what a
      person approved, and a comparison with the previous run (issue #20).
- [x] **Pull request checks**: a GitHub Action that runs a collection, compares snapshots and
      reports in one comment (issue #12).
- [x] **Secrets**: kept in the system keychain, and limited to chosen hosts (issue #13).
- [x] **OAuth 2**: client credentials, and authorization code with PKCE (issue #11).
- [x] **HTTP/2**: used when an HTTPS server chooses it (issue #14).
- [x] **Server-sent events**: shown as they arrive, with limits and cancelling (issue #14).
- [x] **WebSocket**: messages sent and shown while it is open, under the same agent policy (issue
      #14).
