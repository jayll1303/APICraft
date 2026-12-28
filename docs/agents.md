# APICraft for coding agents

APICraft gives a coding agent a way to work with real APIs. The agent can call your requests as
typed tools and check what changed after it edits your code. Your secrets stay hidden from it,
and anything risky waits for you to approve it. Everything the agent touches is a plain file in
the collection, so you review it in Git like the code.

## Connect an agent

`apicraft-cli mcp` is an MCP server on stdin/stdout. It always runs in **agent mode**.

```bash
apicraft-cli mcp --collection path/to/collection --env local
```

For example, with Claude Code:

```bash
claude mcp add apicraft -- apicraft-cli mcp --collection ./api --env local
```

The JSON control channel can run in agent mode too: `apicraft-cli control --agent`.

## What the agent gets

- **Every engine command** as a tool: `collection_open`, `request_run`, `env_select` and the rest
  (`apicraft-cli commands` lists them).
- **Every request as its own tool.** A request becomes `call_<path>`, so `users/get user.bru` is
  `call_users_get_user`. Its inputs are the `{{variables}}` the request reads, plus an optional
  `body`. A call runs the saved request with the active environment, its scripts and its checks.
  The inputs apply to that one call only.
- **Resources**: `apicraft://collection` gives an overview, and `apicraft://request/<path>`
  gives one request with its variables.
- `tools/list_changed` and `resources/list_changed` notifications when the collection changes.

## Agent mode

![The Agent panel asking to approve a POST request, with the active policy and recent activity](screenshots/apicraft-agent-panel.jpg)

| Protection | What it does |
| --- | --- |
| Policy | `apicraft.policy.json` at the collection root sets limits on every request an agent sends (see below). |
| Approval | Requests the policy marks wait for a person. Unanswered requests are refused after 120 s (`--approval-timeout`). The scheme, host and port are always shown as they are. The rest of the address has no secret the agent's session knows and nothing that looks like a credential. A secret the agent stored itself, or a variable with a name such as `token`, is left out of the query only, so it can hide neither the path nor what a WebSocket message says. |
| Redaction | Secret environment values and `.env` values in any output appear as `[secret:name]`, and cookie values as `[secret:cookie:name]`. |
| Host limits | A secret limited to certain hosts is sent nowhere else, whoever sends the request. |
| Locked commands | Agents cannot run `env.get` or `cookies.list` with `reveal`, `cookies.enable`, `secrets.limit`, `secrets.reset`, `oauth.login`, `oauth.logout`, `agent.approve` or `agent.deny`. |
| Activity log | Every command and request of an agent is recorded, without secrets ([below](#activity-log)). |

These protections cover an agent that reaches APICraft only through MCP or the control channel.
An agent that can run shell commands can also start `apicraft-cli` without agent mode, or edit
the policy file. Limit its shell access in its own settings.

### The policy file

```json
{
  "default": {
    "approve_methods": ["DELETE"]
  },
  "environments": {
    "local": {},
    "prod": {
      "allow_hosts": ["api.example.com", "*.example.com"],
      "deny_methods": ["DELETE"],
      "approve_methods": ["POST", "PUT", "PATCH"],
      "max_requests_per_minute": 30
    }
  }
}
```

An environment's own entry replaces `default` completely. Each entry can set:

- `allow_hosts`: hosts the agent may send to. Leave it empty to allow any host. `*.x.com` also
  matches `x.com`.
- `deny_methods`: methods the agent may never send.
- `approve_methods`: methods that need your approval. Set `require_approval: true` to require
  approval for every request.
- `max_requests_per_minute`: a rate limit for the agent's requests.

The policy is checked on the final request, after scripts and variables have run. If the policy
file is not valid, every agent request is refused. `agent.policy` shows the rules for the active
environment. Without a policy file, agents may send any request; secrets are still redacted.

Redirects follow the policy too. Each redirect must lead to an allowed host with an allowed
method, and counts towards the rate limit. When a request needs approval, a redirect to another
server (scheme, host or port) needs its own. Requests count when they are sent: one that nobody
approves uses up nothing, and the wait for approval does not make it count earlier.

What a redirect to another server carries is the same for agents and people: a few harmless headers,
no body, and the address the server chose. See [Redirects](../README.md#redirects). A server on an
allowed host can put anything it was sent into that address, so the host list is what limits where
a value can go.

### Secrets limited to hosts

Without a limit, an agent can put any secret of the environment into a request to any host the
policy allows. Limit a secret to the hosts it is meant for (see
[Secrets](../README.md#limit-a-secret-to-hosts)), and a request or a redirect that would take it
elsewhere is refused, with or without a policy file. An agent can see the limits with
`secrets.status`. It cannot change or remove one, delete a limited secret, or turn it into a plain
variable. It can give a limited secret a new value; the limit stays.

### OAuth 2

An agent's requests use the OAuth 2 tokens of the active environment. The agent does not see them:
they appear as `[secret:oauth2:…]` in all output, history and snapshots, and scripts cannot read
them. The same goes for the tokens in any response of a token endpoint, that is a JSON object with
`access_token` and `token_type`; scripts and `vars:post-response` can still pass those on.

Getting a token with client credentials and refreshing one are requests like any other: the policy's
hosts, methods, rate limit and approval apply to them. Add the authorization server to
`allow_hosts`. A policy that denies or asks for `POST` also does so for tokens. Only a person can
sign in in the browser or forget a token.

A token has no host limit of its own: like a secret without one, an agent can send it to any host the
policy allows. Its refresh token only ever goes to the server that granted it.

### Cookies

An agent shares the cookie jar of the active environment, so it can use a session you logged in to,
within the policy. Each environment has its own jar: an agent working in `local` does not send your
`prod` cookies. The cookie list shows an agent names, domains and expiry, not values. Values that
servers send back are hidden by the rules below; a short value repeated outside the cookie headers,
for example in a body, is shown. A hidden value stays hidden for the rest of the session after its
cookie is cleared or replaced.

**What is hidden.**

- In `Cookie` and `Set-Cookie` headers, every value, whatever its length. This includes a `Cookie`
  header written in the request or sent back in a response.
- Everywhere else in output, history, approvals and snapshots, cookie values of 16 or more
  characters: also inside longer text, percent-encoded, or escaped as in JSON. JSON stays valid
  JSON: a number, list or object whose text contains such a value becomes a string. The exception is
  a body APICraft cannot read as JSON (a number such as `1e500`, half of a surrogate pair, more than
  about 128 nested levels): it is cleaned as plain text, so it may no longer be valid JSON.

Sixteen characters are what a session id needs for 64 bits of randomness in hex, and common
frameworks use more. Shorter values, such as `consent=true`, `theme=dark` or `id=5`, are also
ordinary content: hiding them would change unrelated fields and the result of assertions.

**What is not hidden.** This protects against reading a value in output, not against a server that
helps to leak it:

- a value shorter than 16 characters that a server repeats outside the cookie headers, such as in
  a body, even if it is a session id
- a value the server changed: base64, a hash, reversed, or split over several fields
- the length of a value, which the size of the response can give away
- secret *environment* values in scripts: a script reads them with `env.get`, and only whole
  values are replaced in what it logs

**Scripts and assertions.** In an agent session, scripts, tests, assertions and
`vars:post-response` read a response, and variables, in which these values are already replaced by
`[secret:cookie:<name>]`, so a script cannot log one in pieces. Assertions on other fields give the
same result as for you. An assertion that compares a cookie header, or a field that repeats a
hidden value, with a literal value fails for the agent. Such a field can still be passed on:
`token: res.body.token` in `vars:post-response` keeps the real value for `{{token}}` in later
requests, while a script that copies it with `vars.set` stores the placeholder.

A long value that is also ordinary text (`tz=America/New_York`) is replaced wherever that text
appears. A `Cookie` header written as plain text in a request file is part of the collection, which
the agent can read; put its value in a secret variable.

### Streams

A response of server-sent events is a request like any other: the policy, approvals, host limits and
redirect rules apply before it opens.

- **The agent gets the events when the stream is over**, not one by one. A server can send half of a
  secret in one event and the rest in the next, and only the whole stream shows that. Such a secret
  is hidden in all of its pieces: in the data of consecutive events, of the events with one name, in
  ids, names and comments, and in one field of JSON events, as language models send their text.
- **Every call ends.** A stream stops at the request timeout, or after `max_seconds` (up to 300) or
  `max_events` (up to 10,000) of `request_run`. If that happens inside a secret, the part that
  arrived is hidden too, from three characters on.
- Scripts and assertions read the stream with **every** secret replaced, environment values included.

### WebSockets

Opening a WebSocket is a `GET` request for the policy, with the same host and method rules. What is
sent on it could change data like any other method, and APICraft cannot tell, so:

- **A message counts as `POST`.** If `deny_methods` has `POST`, an agent may open a WebSocket that
  only listens, but not send on it.
- **Messages need your approval** as soon as `POST`, `PUT`, `PATCH` or `DELETE` is in
  `approve_methods` or `deny_methods`, or `require_approval` is on. You are asked once, before the
  connection opens, and the request shows every message with your secrets replaced. Secrets the
  agent stored itself stay readable for you there, so that they cannot hide what a message says. An
  agent that lists the approvals gets no messages.
- **Every message counts** towards `max_requests_per_minute`, and so does opening.
- An agent sends the messages of the request and no others: it cannot add one to an open WebSocket.
- A secret that is limited to some hosts is not sent to others in a message either.
- Redirects are not followed.

What is received is hidden like the events of a stream: in consecutive messages, in one field of
JSON messages, and in the reason the server gives for closing. The agent gets all of it when the
WebSocket is closed, and the limits above apply.

A server that mixes the pieces of a secret with other text, or sends them out of order, can still get
them past this, as it can in an ordinary response.

### Approving requests

Waiting requests are stored as files in the user's config folder, under `agent/approvals`. The
agent's process and the app therefore need no connection to each other. You can answer them in
two ways:

- **In the desktop app.** A waiting request opens the **Agent** dialog, and the title bar shows
  how many are waiting. Approve it, or deny it with a reason the agent sees. The dialog also shows
  the policy and recent agent activity. You can open it from the main menu or with Ctrl+K.
- **From a terminal:**
  `apicraft-cli exec agent.approvals`, then
  `apicraft-cli exec agent.approve '{"id":"…"}'` or
  `apicraft-cli exec agent.deny '{"id":"…","reason":"not on prod"}'`.

## Activity log

See what agents did in the **Agent** dialog of the desktop app, or in a terminal:

```bash
apicraft-cli activity                  # newest first; --limit <n>, --json
apicraft-cli activity compare <id>     # a response against its previous run
```

For each command, the log has the agent, the environment and every request it sent:

- **Which agent.** An MCP client introduces itself with a name and version. `--agent-name <name>`
  on `mcp` or `control` sets one instead, for example to tell two sessions apart. The name is what
  the agent says it is: it is not proof.
- **Blocked** requests have the reason: the policy rule, or what the person who denied it wrote.
- **Approved** requests say that a person approved them, or the OAuth 2 token they needed.
- **Compare** shows what changed since the previous run of the same request in the same
  environment, whichever agent sent it. The last 200 responses of up to 256 KB are kept for this.

The log is stored in your user config folder under `agent/`, and never holds secrets or cookies.
It is stricter than what the agent is shown. On top of the values APICraft knows to be secret, it
leaves out values whose name says they are one (`access_token`, `password`), well-known token
shapes, and long mixes of letters and digits such as session ids. They appear as `[hidden]`, and a
comparison says how many values it could not compare. Response headers are not kept. A secret
APICraft does not know, with an ordinary name and the look of a plain word or a short number, cannot
be told from other data.

An agent can read the log too (`agent_activity`), but `agent_compare` gives it only the responses of
the collection it has open.

## Start from an OpenAPI file

```bash
apicraft-cli import ./api openapi.yaml --env local
```

This command reads OpenAPI 3.x and Swagger 2.0 files, in JSON or YAML. It writes one request per
operation, in a folder named after the operation's first tag. The URL becomes
`{{baseUrl}}/path/{{param}}`. Query and header parameters get their examples, and the body is
built from the schema. Auth comes from the security schemes, and each request asserts the first
2xx status.

`baseUrl` and the credential variables go into the environment; credentials are stored as
secrets. The command lists the variables that still need values. It keeps request files that
already exist; `--overwrite` replaces them. Agents use the `collection_import` tool for
the same import, which also reads [Postman and Insomnia collections](../README.md#import).

## Verify a change

1. **Before the change**, save the current responses: `request_snapshot`
   (`{"path": "users/list.bru", "ignore": ["res.body.items[*].id"]}`). Snapshots are stored under
   `.apicraft/snapshots/`; commit them. Known secrets of 8 or more characters are left out. On a
   computer without a value for such a secret, whatever a response has in its place is no change.
2. **After the change**, run `request_diff` or `collection_diff`. Each change is reported by path
   (`res.body.total`) as added, removed, changed or retyped. The status code is compared too.
3. **Turn what you learned into checks** with `request_suggest_assertions` (`"save": true`). It
   adds the status check and a type check for each field (`res.body.user.name: isString`).

`apicraft-cli diff <collection>` exits with status 1 when a response changed, so CI can run it.
`apicraft-cli check <collection>` also runs the checks of each request and shows no response values;
the [GitHub Action](../README.md#check-pull-requests) uses it to report in pull requests.
In the desktop app, Ctrl+K offers the same three actions for the open response. They use the
response already shown and do not send the request again.
