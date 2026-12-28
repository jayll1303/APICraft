<p align="center">
  <img src="assets/brand/apicraft-256.png" width="112" height="112" alt="APICraft icon">
</p>

<h1 align="center">APICraft</h1>

<p align="center">
  <b>A fast, local-first, Git-friendly API client written from scratch in pure Rust.</b><br>
  Built as a clean-room, Bruno-compatible (<code>.bru</code>) community app for the <a href="https://getartcraft.com/">ArtCraft</a> ecosystem.
</p>

<p align="center">
  <img alt="100% Pure Safe Rust" src="https://img.shields.io/badge/100%25-Pure%20Rust-b7410e?style=flat-square&logo=rust">
  <img alt="Linux · Windows · macOS" src="https://img.shields.io/badge/Linux%20%C2%B7%20Windows%20%C2%B7%20macOS-native-26282e?style=flat-square">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-3a3a3a?style=flat-square">
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/apicraft-desktop-dark.jpg">
    <img src="docs/screenshots/apicraft-desktop-light.jpg" alt="APICraft showing a local collection, HTTP headers and a JSON response" width="900">
  </picture>
</p>

APICraft reads and writes `.bru` collections — the plain-text format used by Bruno — so an existing
collection opens as it is and stays reviewable in Git. APICraft is an independent, clean-room
implementation and is not affiliated with Bruno.

## What it does

- **Desktop workbench** on Craft's app shell and theme (`craft-libs`): collection tree, request
  tabs, editors for params, body (JSON, text, XML, GraphQL, form, multipart), headers, auth,
  variables, scripts, assertions, tests and docs; a response viewer with JSON colouring, headers,
  check results and a timeline with the sent request and a curl export.
- **HTTP/1.1 and HTTP/2**: an HTTPS server that supports HTTP/2 gets it, every other one gets
  HTTP/1.1. The response shows which one was used.
- **Server-sent events** show [as they arrive](#server-sent-events), in the app and the CLI.
- **[WebSocket](#websocket)** requests send their messages and show what comes back, live.
- **Environments** with `{{variables}}`, `.env` values and [secrets](#secrets) kept outside the
  collection, in the system keychain. A secret can be limited to the hosts it is meant for.
- **OAuth 2** with client credentials, or a sign-in in your browser (authorization code with
  PKCE). [Tokens](#oauth-2) are kept with your secrets and refreshed when they expire.
- **Cookies** kept between requests, per collection and environment, following domain, path,
  expiry and `Secure` rules. They live in your user config folder, never in the collection.
- **HTTP/1.1 over HTTPS** (rustls with the platform's certificate store), redirects, proxies
  from `HTTPS_PROXY`/`NO_PROXY`, gzip and brotli.
- **Scripts and tests** in [Rhai](https://rhai.rs), a sandboxed Rust scripting language, plus
  declarative assertions (`res.status: eq 200`, `res.body.items: length 3`, ...).
- **Collection runner** in the app and on the command line, with variables chaining from one
  request to the next.
- **Agent-ready**: every action is an engine command with a dotted id (`request.run`,
  `env.set_var`, ...) shared by the GUI, the CLI, a JSON control channel and an MCP server.
- **Built for coding agents** ([docs/agents.md](docs/agents.md)):
  - Every request is an MCP tool (`call_users_get_user`) whose inputs are its `{{variables}}`.
  - Agents run under the collection's `apicraft.policy.json`: allowed hosts, refused methods and
    a rate limit. Risky requests wait until you approve them in the app's Agent panel.
  - Secrets and cookie values (short cookie values only in cookie headers) are redacted from everything an agent sees, and each agent command is logged.

  <p align="center">
    <img src="docs/screenshots/apicraft-agent-panel.jpg" alt="The Agent panel asking to approve a POST request from a coding agent, with the active policy and recent agent activity" width="760">
  </p>

- **Import** ([below](#import)): Postman and Insomnia collections and environments, and OpenAPI 3.x and Swagger
  2.0 files, become a collection with environments. Credentials go to your [secrets](#secrets).
- **Verification**: response snapshots kept in Git, field-by-field diffs after a change, and
  assertions suggested from a real response.

## Install

Download the installer or portable archive for your platform from
[Releases](https://github.com/jayll1303/APICraft/releases) (`.AppImage`, `.deb`, `.tar.gz` on Linux;
`.msi` and `-portable.zip` on Windows; universal `.dmg` on macOS) and verify it against
`SHA256SUMS.txt`. Each package includes both `apicraft` (the desktop app) and `apicraft-cli`.

## Use

```bash
apicraft                                   # open the desktop app
apicraft path/to/collection                # open it with a collection

apicraft-cli list examples/sample-collection
apicraft-cli run examples/sample-collection get-health.bru --env local
apicraft-cli run my-api events.bru --max-time 60               # print events as they arrive
apicraft-cli runner examples/sample-collection --bail --json
apicraft-cli curl examples/sample-collection create-item.bru
apicraft-cli exec collection.list '{}' --collection examples/sample-collection
apicraft-cli control --collection examples/sample-collection   # JSON lines on stdin/stdout
apicraft-cli mcp --collection examples/sample-collection       # MCP server on stdio (agent mode)
apicraft-cli import my-api openapi.yaml                        # requests from an OpenAPI file
apicraft-cli import my-api shop.postman_collection.json staging.postman_environment.json
apicraft-cli diff examples/sample-collection                   # compare with saved snapshots
apicraft-cli check examples/sample-collection                  # run it all and compare, for CI
apicraft-cli cookies examples/sample-collection                # view cookies (clear, on, off)
apicraft-cli secrets examples/sample-collection                # where secrets are, and their hosts
apicraft-cli oauth my-api login users/list.bru                 # sign in with OAuth 2
apicraft-cli commands                                          # every engine command
```

On desktop, click the collection name at the top left to open, create or switch collections.
The main menu beside it includes history and the collection runner. Set
`APICRAFT_TITLEBAR=system` before launch to use the system title bar.

Pick an environment in the sidebar and use **+** beside the tabs to create a
request. **Send** runs the current draft. **Save** writes it to disk. The response sits beside
the editor on wide windows and moves below it when space is tight. Drag the divider to resize
the panes. In a narrow editor, **More** holds variables, scripts, assertions, tests and docs.

Use Ctrl+K to find requests and commands, Ctrl+Enter to send, Ctrl+F to search the response
body, Ctrl+S to save and Ctrl+W to close the tab. Use Cmd on macOS.

## Server-sent events

A response with the content type `text/event-stream` is followed until the server ends it. No
setting is needed.

- **In the app** the events appear in the **Events** tab while they arrive. Click one to see all of
  it, with JSON formatted. **Cancel** stops the stream and keeps what arrived. So does closing the
  tab, the collection or the app, or sending the request again.
- **On the command line** `run` prints each event as it arrives, and `--json` prints the whole
  result at the end.
- **Every stream ends.** It stops after 10,000 events or 16 MB, and after a time: one hour in the
  app, the request timeout (`--timeout`, 30 s) everywhere else. `--max-time` and `--max-events` set
  other limits for `run`. The response says why it ended.
- **Afterwards** scripts, assertions, tests and snapshots work on the text of the stream
  (`res.body`). A stream that a limit stopped is a normal response; one whose connection broke is
  an error, and keeps what arrived.

APICraft does not connect again after a stream ends.

## WebSocket

Pick **WS** in the list of methods to make a WebSocket request. Its **Body** tab becomes
**Messages**. The address starts with `ws://` or `wss://`; headers, auth, cookies and variables
work as in any other request.

- **Connect** opens the WebSocket and sends the messages of the request, in their order. What was
  sent and received appears in the response while it happens. **Send now** sends one of the
  messages again, and the line above the list sends any other text. **Disconnect** closes it.
- **On the command line** `run` does the same, prints each message, and stops when the server
  closes the connection or a limit is reached. The limits are those of
  [server-sent events](#server-sent-events): `--max-events` counts received messages, and without
  `--max-time` the command listens for the request timeout.
- **Afterwards** `res.status` is 101 and `res.body` is a list of the received messages, so
  `res.body[0].id: eq 7` checks a field of the first one. A message that is not JSON is a string.
- **An error** is a server that answers with anything but a WebSocket, or a connection that breaks.
  Redirects are not followed.

The file has a `ws` block in place of the method, and one `body:ws` block for each message:

```text
meta {
  name: Live prices
  type: ws
  seq: 1
}

ws {
  url: wss://api.example.com/live
  body: ws
  auth: inherit
}

body:ws {
  name: subscribe
  type: json
  content: '''
    { "subscribe": "{{symbol}}" }
  '''
}

settings {
  timeout: 5000
  keepAliveInterval: 20000
}
```

The settings are optional, in milliseconds: how long connecting may take, and how often a ping goes
out. They are changed in the file. Binary messages can be received, not sent.

## Import

- **Postman**: export the collection as **Collection v2.1**, and each environment as its own file.
- **Insomnia**: export one collection, as YAML (version 5) or JSON (version 4). Its environments are
  in the same file; a global environment is a file of its own.

Then choose **Import…** in the main menu or Ctrl+K and pick all of the files together, or run
`apicraft-cli import <collection> <file>...`. Existing files and variable values are kept; the CLI's
`--overwrite` replaces them. An environment whose name differs only in capitals is the same one.

Afterwards a report shows how many requests were imported, how many can run as they are, miss
variables or have scripts, and lists everything that was not converted. The counts hold for one
environment, which the report names: the one given with `--env`, else the first.

- **Requests** keep their order, folders, parameters, headers, bodies and descriptions. Each one
  gets the bearer, basic, API key or OAuth 2 auth it inherits.
- **OAuth 2** settings are converted for client credentials and authorization code, also with PKCE
  (S256). Tokens in the export are not: with client credentials a request gets its own, and with an
  authorization code you [sign in](#oauth-2) once. For the other grants, or when something is missing,
  the exported access token is used as it is and not renewed; the report says so.
- **Variables** of the collection and the globals become part of every imported environment, below
  that environment's own. Variables inside a variable's value are filled in once, while importing.
- **Secrets** are stored outside the collection, which gets a `{{variable}}` instead. A value
  counts as a secret when Postman or Insomnia marks it so, when it is used as a credential, when its name says so
  (`password`, `X-Api-Key`), when it follows `Bearer` or `Basic`, or when it has the shape of a
  well-known token. **Review the files before you commit them**: a secret with none of these signs,
  such as a webhook address, looks like ordinary text.
- **Not converted, but listed**: JavaScript scripts, other kinds of auth, saved responses, files sent
  as a body, Postman's own variables such as `{{$guid}}`, Insomnia's template tags and filters, methods outside the usual seven, and
  per-request settings. For a form field that uploads a file, only the file name is kept.
- **Insomnia** also has nested variables: `_.api.url` becomes `{{api.url}}`. Values in its vault are
  encrypted, so the report lists them as `vault.<name>` to be filled in.

## Secrets

Mark an environment variable as secret and its value goes to the system keychain: Windows
Credential Manager, the macOS Keychain or the Linux Secret Service (GNOME Keyring, KWallet). The
`.bru` file only lists its name. Up to v0.3.1 the values were in plain text in your user config
folder, under `secrets/`. They move to the keychain the first time the collection is opened, and
each one leaves that file only after the keychain has given it back unchanged.

- **Without a keychain**, as on many Linux servers and in CI, the plain text file is still used. The
  **Environments** window and `apicraft-cli secrets` say so and why, and the app and the CLI warn
  when they use or save a secret there. The file is readable by your user account only. Set
  `APICRAFT_SECRET_STORE=file` to choose the file yourself, for example in CI.
- **Once secrets are in the keychain, the file is never used instead.** If the keychain is locked or
  not running, requests that need a secret end with an error and nothing is lost. Unlock it and try
  again.
- **If the keychain no longer has them**, because it was reset or your config folder comes from
  another computer, the app and the CLI say so. Click **Start again** in the **Environments** window or
  run `apicraft-cli secrets <collection> reset`, then enter the secrets again. Limits to hosts stay.
  If the old secrets were only out of sight, for example in a KeePassXC database that was not open,
  they come back when you open the collection with that database open. Secrets you entered meanwhile
  keep their new value.
- **macOS** asks before a program reads an entry that another one wrote: `apicraft-cli` after a
  change in `apicraft`, the other way round, and either after an update. There is one entry for all
  secrets of a collection, so it is one question.
- **Older versions** do not see secrets that moved, and cannot delete them. A secret you save with
  an older version moves to the keychain the next time a newer one opens the collection. Older
  versions do not know host limits either, so do not use one with a limited secret.

### Limit a secret to hosts

In the **Environments** window, click **any host** beside a secret, or run:

```bash
apicraft-cli secrets my-api limit --name token --env prod --domain "api.example.com,*.example.org"
apicraft-cli secrets my-api unlimit --name token --env prod
```

- `api.example.com` is that exact host. `*.example.org` is `example.org` and everything below it.
  A wildcard for a whole top-level domain, such as `*.com`, is refused. Ports and schemes do not
  matter. This is the matching that `allow_hosts` in the [agent policy](docs/agents.md) uses.
- A request that would take the secret to another host is not sent, wherever the secret stands:
  address, header, body or auth. A redirect to another host is not followed if it carries the
  secret. A curl export refuses it too.
- It is the same for people, scripts and agents. A script gets the secret from `env.get` only when
  the request goes to an allowed host, and may not change the host after that. An agent cannot
  change or remove a limit.
- Without a limit, a secret can go to any host you send it to.

The final request is searched for the value itself, also percent-encoded or escaped as in JSON. A
value that a script or a server has changed (base64, a hash, a piece of it) is not recognised, and
neither is one of fewer than four characters inside longer text.

## OAuth 2

Pick **OAuth 2** in the **Auth** tab of a request, or set it in `collection.bru` or `folder.bru` and
let requests inherit it. The settings are stored in Bruno's `auth:oauth2` block, with its
`additional_params` blocks. Tokens are never written into the collection. They are kept with your
[secrets](#secrets), separately for each environment.

- **Client credentials**: the first request gets a token by itself.
- **Authorization code**: click **Sign in**, or run
  `apicraft-cli oauth <collection> login <request.bru>`. Your browser opens, and returns to an
  address on this computer that only exists during the sign-in. Sending a request never
  opens the browser; without a token it ends with an error that says how to sign in.
- **Callback URL**: leave it empty for any free port, which most servers accept for `127.0.0.1`. If
  yours needs a fixed one, use for example `http://127.0.0.1:8765/callback` and allow it there. With
  `localhost`, the port must be free for IPv4 and IPv6. An address on another computer does not work,
  so a collection that uses one needs a change here.
- **Expiry**: an expired token is refreshed before the request is sent, once, even if several
  requests or programs need it. If that fails, the request is not sent, the error says why, and the
  login is kept. With client credentials a new token is fetched instead.
- **Changed settings**: a token belongs to the token name and to the server addresses, client and scope
  it was granted for. After a change you need a new one, and the earlier one is kept for requests that
  still have those settings. Two requests can use the same token name with different settings.
- **Tokens from v0.4.1 and older** are not used any more, so sign in once more after the update.
  `apicraft-cli oauth <collection>` and the **Auth** tab still show them. A new token with the same
  name replaces them, and **Forget token** or `logout` removes them.
- **Client secret**: put it in a secret variable. APICraft does not save a secret that is typed into
  the settings; **Move to a secret variable** does it for you. It can be
  [limited](#limit-a-secret-to-hosts) to the host of the authorization server.
- `state` in the file is kept but not used: every sign-in has its own random one. The grant types
  `password` and `implicit` are kept in the file and cannot be used.

`apicraft-cli oauth <collection>` lists the tokens of an environment without their values, and
`logout` forgets those with one name (`--name`, by default `credentials`). Forgetting a token does not tell the server.

## Cookies

Cookies a response sets are sent with later matching requests, in the app, the collection runner
and the CLI. Each environment of a collection has its own jar, saved in your user config folder
under `cookies/`, so a login carries over to the next `apicraft-cli` call. Session cookies are kept
too, until you clear them.

- **View, clear or turn off**: open **Cookies** from the main menu or Ctrl+K, or run
  `apicraft-cli cookies <collection> [list|clear|on|off] [--env <name>]`. `clear` takes `--domain`
  and `--name`; `list` masks values unless you add `--reveal`. Turning cookies off applies to the
  whole collection and keeps the stored ones.
- **A `Cookie` header you write wins**: it is sent exactly as written and the jar adds nothing to
  that request. An empty `Cookie` header therefore sends no stored cookies. Cookies in the response
  are still stored. The written header is not repeated when the server redirects; the jar's cookies
  for the new URL are sent instead.
- **Refused**: cookies for a domain the server is not part of or for a public suffix such as
  `com` or `github.io`, and `Secure` cookies over plain HTTP, `localhost` included. As in browsers,
  ports do not separate cookies.
- The sent request shows stored cookies by name with the value hidden, and a curl export leaves
  them out. Snapshots, which are part of the collection, have cookie values of 16 or more characters
  and secrets of 8 or more replaced, and suggested assertions skip fields named after one. Shorter values are kept, because
  they are also ordinary content; see [docs/agents.md](docs/agents.md#cookies).
- The app and the CLI can change cookies at the same time without losing a change. When another
  process is busy with them, `clear`, `on` and `off` wait up to five seconds in the CLI and a
  fraction of a second in the app, then say that nothing was changed.

## Redirects

Redirects are followed up to ten times. `Authorization` and a `Cookie` header you wrote are never
repeated. When a redirect leads to another origin (a different scheme, host or port, so also from
`http` to `https`):

- **Headers**: only `Accept`, `Accept-Language` and `User-Agent` are sent on. Every other header of
  the request is dropped, whatever its name or value, and does not come back if a later redirect
  returns to the first origin.
- **Address**: the new address is what the server's `Location` says. APICraft adds nothing from the
  original query. What the server itself puts there is sent, even if it copied a secret.
- **Body**: it is never sent to another origin. After 301, 302 and 303 there is none; a 307 or 308
  that asks for it is not followed, and the run ends with an error.
- **Cookies**: those stored for the new address apply as usual.

Within the same origin the other headers are repeated. A 307 or 308 is followed for GET, HEAD and
OPTIONS only.

## Scripts

Scripts are Rhai, not JavaScript. A collection written for Bruno keeps its scripts on disk
untouched, but JavaScript scripts do not run until they are ported. In a script:

```rhai
// before the request
req.set_header("X-Request-Id", "42");
vars.set("started", "yes");

// after the response, and in tests
vars.set("token", res.body.token);
test("created", || expect(res.status == 201));
```

What a script sets lasts until the collection is closed. `env.set` changes the environment the request
was started in, also when you have picked another one since, and not its file. A stream can stay open
while you go on working: a variable you change meanwhile keeps your value, and the script log of the
request says so. Of two requests that set the same variable, the one that did it last counts.

## Check pull requests

The GitHub Action in this repository runs a collection, fails when a request or one of its checks
fails, and compares every response with its [snapshot](docs/agents.md#verify-a-change).

```yaml
on: pull_request

permissions:
  contents: read
  pull-requests: write        # for the comment

concurrency:                  # two runs at once could each write a comment
  group: api-check-${{ github.event.pull_request.number }}

jobs:
  api:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      # Start your API here.
      - uses: jayll1303/APICraft@v0.4.1
        with:
          collection: api/collection
          environment: ci
          variables: baseUrl=http://127.0.0.1:8080
          secrets: |
            apiKey=${{ secrets.API_KEY }}
```

- **Version**: at a release tag, `v0.4.1` or newer, the action downloads that release of
  `apicraft-cli` and verifies its checksum. At a branch or commit it builds the CLI from source,
  which takes a few minutes and needs Rust on the runner. `v0.4.0` works on Linux and macOS runners,
  but fails on Windows runners.
- **Comment**: the first failure or changed response writes one comment, and later runs update it.
  Pull requests from forks get a read-only token, so there the report is only in the job summary.
  Do not switch to `pull_request_target` for them: it would run their code with your secrets.
- **Changed responses** do not fail the job unless you set `fail-on-changes: true`. When a change is
  intended, save the snapshot again and commit it.
- **Secrets**: the report and the log name the request, the check and the field that differ, and
  never show a value from a response. Pass secrets in `secrets`, not in `variables`.
- **Values with several lines**, such as a private key, go between a line `name<<END` and a line
  `END`, in versions after `v0.4.1`:

  ```yaml
          secrets: |
            apiKey=${{ secrets.API_KEY }}
            signingKey<<END
            ${{ secrets.SIGNING_KEY }}
            END
  ```

[action.yml](action.yml) lists all inputs, and [this workflow](.github/workflows/api-check.yml)
tries the action on [a small example](examples/pull-request-check). On your machine,
`apicraft-cli check <collection>` gives the same result.

## Build from source

```bash
cargo run -p xtask -- ci        # layers, pins, fmt, clippy, tests
cargo run -p apicraft           # desktop app
cargo run -p apicraft-cli -- commands
```

The toolchain is pinned in `rust-toolchain.toml`. The desktop app uses `craft-libs`, pinned by
commit, together with Craft's forks of egui and winit (see `[patch.crates-io]` in `Cargo.toml`);
`cargo run -p xtask -- pins` checks that every egui crate comes from that fork.

For native Windows GNU builds, put MinGW-w64's `gcc` and `windres` on PATH. The desktop
app and UI tests use the [Windows manifest](packaging/windows/apicraft.manifest) for
Common Controls v6. If Vulkan initialization stalls before the window appears, set
`$env:WGPU_BACKEND = "dx12"` in PowerShell before launching the app.

## Layout

| Crate | Role |
| --- | --- |
| `crates/core` | `.bru` parser and writer, collections, environments, interpolation, conversion from OpenAPI, Postman and Insomnia |
| `crates/http` | request preparation, HTTP/1.1, HTTP/2 and WebSocket transport, cookie rules, assertions |
| `crates/script` | Rhai sandbox for scripts and tests (no APICraft dependencies) |
| `crates/engine` | engine commands, sessions, runs, secrets, OAuth 2, cookies, history, agent mode, imports, snapshots |
| `crates/mcp` | MCP server: engine commands and collection requests as tools, requests as resources |
| `crates/ui-egui` | desktop workbench on craft-libs |
| `apps/apicraft`, `apps/apicraft-cli` | the two binaries |

See [AGENTS.md](AGENTS.md) for the rules every change follows and [docs/gaps.md](docs/gaps.md)
for what is not done yet.

## License

MIT OR Apache-2.0.
