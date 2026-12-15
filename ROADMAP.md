# APICraft Roadmap

- [x] **M0 — Workspace & Standards**: ArtCraft-compliant Rust workspace, lints, `xtask layers`, `craft-app.json`.
- [x] **M1 — Core `.bru` Engine**: Clean-room `.bru` parser/serializer, variable interpolation, collection loader.
- [x] **M2 — Execution & Agent Surface**: Command-first engine, HTTP/1.1 runner, assertions, CLI (`apicraft-cli`), stdio MCP server.
- [ ] **M3 — Native GUI (`egui` + `craft-ui`)**: Connect `crates/ui-egui` to `eframe` + `storytold/craft-libs` (`craft-ui`, `craft-theme`).
- [ ] **M4 — TLS, GraphQL & Scripting**: Add `rustls` HTTPS transport, GraphQL/gRPC support, and pure-Rust Rhai scripting sandbox.
- [ ] **M5 — ArtCraft Community Onboarding**: Multi-platform CI releases with `SHA256SUMS.txt`, Crafting Hub (`craft.ing`) listing, and `storytold/craft-launcher` community catalog PR.
