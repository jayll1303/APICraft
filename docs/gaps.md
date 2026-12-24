# Known gaps

What works, what works differently from Bruno, and what is missing.

| Area | Status | Notes |
| --- | --- | --- |
| `.bru` requests, folders, collection, environments | Done | `meta`, methods, params, headers, auth (none, inherit, bearer, basic, API key, OAuth 2), bodies (JSON, text, XML, GraphQL with variables, form, multipart), vars, assertions, scripts, tests, docs, `~` disabled entries, `folder.bru`, `collection.bru`, `.env`. |
| Secrets | Done | Secret environment values live in the system keychain, never in the `.bru` file, and can be limited to hosts. Without a keychain they are plain text in the user config folder (`APICRAFT_CONFIG_DIR` to override). See [Secrets](../README.md#secrets). |
| HTTP | Partial | HTTP/1.1 over HTTP and HTTPS, redirects, proxies, gzip/brotli, timeouts, `--insecure`. No HTTP/2, no client certificates, no WebSocket, gRPC or SSE. |
| OAuth 2 | Done | Client credentials, and authorization code with PKCE and a loopback redirect; refresh on expiry. See [OAuth 2](../README.md#oauth-2). No `password`, `implicit` or device grants (kept in the file), no callback on another computer, no `{{$oauth2.…}}` variables outside the request that has the settings. |
| Cookies | Done | One jar per collection and environment, in the user config folder. Domain, path, expiry, `Secure`, `HttpOnly` and public suffix rules; `SameSite` is ignored. Values are stored as plain text, unlike secrets. Cookies cannot be added or edited by hand, and scripts have no cookie functions. |
| Scripts | Different | Scripts run in Rhai, not JavaScript. JavaScript scripts from Bruno collections are kept on disk but do not run; `require`, npm modules and `bru.sendRequest` have no equivalent. |
| Assertions | Done | About 30 operators (`eq`, `gt`, `contains`, `matches`, `length`, `isJson`, ...). |
| Desktop app | Done, early | Editors, runner, history, environments, response search, recent collections, light and dark themes, and drag and drop in the tree. The workbench remembers panel widths. The stacked response height is session-only. |
| Keyboard | Partial | Ctrl/Cmd+K, Enter, F, S and W. No configurable keymap. |
| Import | Partial | OpenAPI 3.x and Swagger 2.0 (JSON or YAML), Postman collections (v2.0, v2.1) and environments, and Insomnia exports (v4 JSON, v5 YAML), through `collection.import` and `apicraft-cli import`. OpenAPI: only local `$ref`s are followed, and only the first security scheme is used. Postman: JavaScript, saved responses, auth other than bearer, basic, API key and an OAuth 2 token, and Postman's own variables are listed, not converted; secrets are recognised by name, use or shape. Insomnia: the same, and template tags, filters, WebSocket, Socket.IO and gRPC requests, cookies, certificates and test suites are listed, not converted; vault values are encrypted, so they have to be entered again. |
| CLI, control channel, MCP | Done | All engine commands are reachable from `apicraft-cli exec`, `control` and `mcp`. MCP also lists each request as a `call_*` tool and as a resource. |
| Agent mode | Done | `apicraft.policy.json` (hosts, methods, rate limit, approval), approvals in the desktop app or from the CLI, secret redaction, activity log. This only protects agents that reach APICraft through MCP or the control channel; an agent with shell access can avoid it. See [agents.md](agents.md). |
| Snapshots and diffs | Done | Snapshots are stored in `.apicraft/snapshots`. Diffs compare JSON field by field with `[*]` ignore patterns; text bodies are compared whole. Suggested assertions check the status and field types, two levels deep. |
| Releases | Ready | The release workflow builds Linux x86_64 (`.AppImage`, `.deb`, `.tar.gz`), macOS universal (`.dmg`, CLI `.zip`), and Windows x64 (`.msi`, `-portable.zip`) with `SHA256SUMS.txt`. Binaries are not code-signed or notarized. |
| Craft launcher listing | Ready to submit | Onboarding assets (`catalog-entry.toml`, 14-language `i18n-taglines.tsv`, icon license, and checklist) live in `docs/artcraft-onboarding/`; the listing is requested through the form at <https://getartcraft.com/beta>, which has not been submitted yet, followed by maintainer review. |
