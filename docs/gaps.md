# Known gaps

What works, what works differently from Bruno, and what is missing.

| Area | Status | Notes |
| --- | --- | --- |
| `.bru` requests, folders, collection, environments | Done | `meta`, methods, params, headers, auth (none, inherit, bearer, basic, API key), bodies (JSON, text, XML, GraphQL with variables, form, multipart), vars, assertions, scripts, tests, docs, `~` disabled entries, `folder.bru`, `collection.bru`, `.env`. |
| Secrets | Done | Secret environment values live in the user config folder (`APICRAFT_CONFIG_DIR` to override), never in the `.bru` file. Not in the OS keychain yet. |
| HTTP | Partial | HTTP/1.1 over HTTP and HTTPS, redirects, proxies, gzip/brotli, timeouts, `--insecure`. No HTTP/2, no cookie jar, no client certificates, no OAuth 2 flows, no WebSocket, gRPC or SSE. |
| Scripts | Different | Scripts run in Rhai, not JavaScript. JavaScript scripts from Bruno collections are kept on disk but do not run; `require`, npm modules and `bru.sendRequest` have no equivalent. |
| Assertions | Done | About 30 operators (`eq`, `gt`, `contains`, `matches`, `length`, `isJson`, ...). |
| Desktop app | Done, early | All editors, runner, history and environments. Not yet: response search, saving window layout and recent collections between launches, in-app theme switch (it follows Craft's theme), drag and drop in the tree. |
| Keyboard | Partial | Ctrl/Cmd+Enter, S and W. No configurable keymap. |
| Import | Missing | No import from Postman, Insomnia or OpenAPI. |
| CLI, control channel, MCP | Done | All engine commands are reachable from `apicraft-cli exec`, `control` and `mcp`. |
| Releases | Ready | The release workflow builds Linux x86_64 (`.AppImage`, `.deb`, `.tar.gz`), macOS universal (`.dmg`, CLI `.zip`), and Windows x64 (`.msi`, `-portable.zip`) with `SHA256SUMS.txt`. Binaries are not code-signed or notarized. |
| Craft launcher listing | Ready to submit | Onboarding assets (`catalog-entry.toml`, 14-language `i18n-taglines.tsv`, icon license, and checklist) live in `docs/artcraft-onboarding/`; pending PRs to `storytold/craft-launcher` and `storytold/craft-launcher-assets` and maintainer review. |
