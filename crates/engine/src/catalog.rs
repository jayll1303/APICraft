//! The command catalog: every user-visible action of APICraft, by dotted id. The GUI, the CLI
//! (`apicraft-cli exec <id> <json>`) and the MCP server all read this one list.

use serde::Serialize;

/// One argument of a command, for help text and the MCP input schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ParamSpec {
    pub name: &'static str,
    /// A JSON Schema type: `string`, `boolean`, `integer`, `array` (of strings), `object`.
    pub kind: &'static str,
    pub required: bool,
    pub description: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CommandSpec {
    pub id: &'static str,
    pub description: &'static str,
    pub params: &'static [ParamSpec],
}

impl CommandSpec {
    /// The command's MCP tool name: the id with dots as underscores (`request.run` →
    /// `request_run`).
    #[must_use]
    pub fn tool_name(&self) -> String {
        self.id.replace('.', "_")
    }
}

const fn p(
    name: &'static str,
    kind: &'static str,
    required: bool,
    description: &'static str,
) -> ParamSpec {
    ParamSpec {
        name,
        kind,
        required,
        description,
    }
}

const PATH: ParamSpec = p(
    "path",
    "string",
    true,
    "Request file path relative to the collection root, e.g. users/list.bru",
);
const MAX_SECONDS: ParamSpec = p(
    "max_seconds",
    "integer",
    false,
    "Listen to a stream (server-sent events, WebSocket) this long, 1 to 300 (default: the request timeout)",
);
const MAX_EVENTS: ParamSpec = p(
    "max_events",
    "integer",
    false,
    "Stop a stream after this many events or received messages, 1 to 10000",
);
const DRAFT: ParamSpec = p(
    "request",
    "object",
    false,
    "Unsaved request to use instead of the file (same shape as request.get returns)",
);

/// Canonical command catalog shared across GUI, CLI, and MCP surfaces.
pub const COMMAND_CATALOG: &[CommandSpec] = &[
    CommandSpec {
        id: "app.commands",
        description: "List every APICraft command with its arguments",
        params: &[],
    },
    CommandSpec {
        id: "collection.open",
        description: "Open a local .bru collection directory",
        params: &[p("path", "string", true, "Collection directory")],
    },
    CommandSpec {
        id: "collection.create",
        description: "Create a new, empty collection directory and open it",
        params: &[
            p("path", "string", true, "Directory to create"),
            p(
                "name",
                "string",
                false,
                "Collection name (default: directory name)",
            ),
        ],
    },
    CommandSpec {
        id: "collection.reload",
        description: "Read the open collection from disk again",
        params: &[],
    },
    CommandSpec {
        id: "collection.info",
        description: "Name, root, folders and counts of the open collection",
        params: &[],
    },
    CommandSpec {
        id: "collection.list",
        description: "List requests in the open collection",
        params: &[],
    },
    CommandSpec {
        id: "collection.run",
        description: "Run every request of the collection, or of one folder, in order",
        params: &[
            p(
                "folder",
                "string",
                false,
                "Folder relative to the root (default: all)",
            ),
            p(
                "stop_on_failure",
                "boolean",
                false,
                "Stop at the first failing request",
            ),
        ],
    },
    CommandSpec {
        id: "collection.import",
        description: "Import files another tool exported into the open collection: an OpenAPI or \
            Swagger file, a Postman collection (v2.1) with its environments, or an Insomnia export. \
            Credentials go to the secret store; the report says which requests can run and what was left out",
        params: &[
            p(
                "files",
                "array",
                true,
                "Paths to the files, e.g. a Postman collection and its environments",
            ),
            p(
                "folder",
                "string",
                false,
                "Folder of the collection to import into (default: root)",
            ),
            p(
                "environment",
                "string",
                false,
                "Environment for the imported variables (default: the exported one, else active)",
            ),
            p(
                "overwrite",
                "boolean",
                false,
                "Replace files and variable values that already exist (default: keep them)",
            ),
        ],
    },
    CommandSpec {
        id: "collection.check",
        description: "Run every request once and compare each response with its snapshot. Reports \
            failed checks and where responses changed, without any value from a response",
        params: &[p(
            "folder",
            "string",
            false,
            "Check only this folder of the collection",
        )],
    },
    CommandSpec {
        id: "collection.import_openapi",
        description: "Write the operations of an OpenAPI 3.x or Swagger 2.0 file (JSON or YAML) \
            into the open collection as requests, with an environment for baseUrl and credentials",
        params: &[
            p("file", "string", true, "Path to the OpenAPI file"),
            p(
                "folder",
                "string",
                false,
                "Folder of the collection to import into (default: root)",
            ),
            p(
                "environment",
                "string",
                false,
                "Environment for the imported variables (default: active, else openapi)",
            ),
            p(
                "overwrite",
                "boolean",
                false,
                "Replace request files that already exist (default: keep them)",
            ),
        ],
    },
    CommandSpec {
        id: "folder.create",
        description: "Create a folder in the open collection",
        params: &[p(
            "path",
            "string",
            true,
            "Folder path relative to the root",
        )],
    },
    CommandSpec {
        id: "env.list",
        description: "List environments and the active one",
        params: &[],
    },
    CommandSpec {
        id: "env.select",
        description: "Select the active environment by name (null for none)",
        params: &[p("name", "string", false, "Environment name")],
    },
    CommandSpec {
        id: "env.get",
        description: "Show an environment's variables (secret values masked unless reveal)",
        params: &[
            p("name", "string", false, "Environment (default: active)"),
            p("reveal", "boolean", false, "Show secret values"),
        ],
    },
    CommandSpec {
        id: "env.create",
        description: "Create an empty environment",
        params: &[p("name", "string", true, "Environment name")],
    },
    CommandSpec {
        id: "env.set_var",
        description: "Set an environment variable; secrets are kept outside the collection",
        params: &[
            p("name", "string", false, "Environment (default: active)"),
            p("key", "string", true, "Variable name"),
            p("value", "string", true, "Value"),
            p(
                "secret",
                "boolean",
                false,
                "Store as a secret, never written to the repo",
            ),
        ],
    },
    CommandSpec {
        id: "env.remove_var",
        description: "Remove a variable from an environment",
        params: &[
            p("name", "string", false, "Environment (default: active)"),
            p("key", "string", true, "Variable name"),
        ],
    },
    CommandSpec {
        id: "secrets.status",
        description: "Where the collection's secrets are kept (system keychain or a plain file) \
            and which are limited to some hosts",
        params: &[],
    },
    CommandSpec {
        id: "secrets.reset",
        description: "Start again with no secrets after the system keychain has lost them (people \
            only, not agents)",
        params: &[],
    },
    CommandSpec {
        id: "secrets.limit",
        description: "Limit a secret to some hosts, or remove its limit (people only, not agents)",
        params: &[
            p("name", "string", false, "Environment (default: active)"),
            p("key", "string", true, "Secret name"),
            p(
                "hosts",
                "array",
                true,
                "Hosts such as api.example.com, or *.example.com for a domain and its \
                 subdomains; an empty list removes the limit",
            ),
        ],
    },
    CommandSpec {
        id: "oauth.login",
        description: "Get a new OAuth 2 token for a request's settings; may open the browser \
            (people only, not agents)",
        params: &[p("path", "string", true, "Request file")],
    },
    CommandSpec {
        id: "oauth.status",
        description: "The active environment's OAuth 2 tokens and when they expire, without values",
        params: &[],
    },
    CommandSpec {
        id: "oauth.logout",
        description: "Forget an OAuth 2 token of the active environment (people only, not agents)",
        params: &[p(
            "id",
            "string",
            false,
            "The token name (credentials_id) in its settings; forgets every token with that name (default: credentials)",
        )],
    },
    CommandSpec {
        id: "vars.list",
        description: "List runtime variables set by scripts and post-response vars",
        params: &[],
    },
    CommandSpec {
        id: "vars.set",
        description: "Set a runtime variable for this session",
        params: &[
            p("key", "string", true, "Variable name"),
            p("value", "string", true, "Value"),
        ],
    },
    CommandSpec {
        id: "vars.clear",
        description: "Forget every runtime variable",
        params: &[],
    },
    CommandSpec {
        id: "cookies.list",
        description: "Cookies kept for the active environment, and whether cookies are on \
            (values masked unless reveal)",
        params: &[p("reveal", "boolean", false, "Show cookie values")],
    },
    CommandSpec {
        id: "cookies.clear",
        description: "Forget the active environment's cookies: all, or those of a domain or name",
        params: &[
            p("domain", "string", false, "Only this cookie domain"),
            p("name", "string", false, "Only cookies with this name"),
        ],
    },
    CommandSpec {
        id: "cookies.enable",
        description: "Turn sending and storing cookies on or off for the open collection \
            (people only, not agents)",
        params: &[p("enabled", "boolean", true, "Whether to use cookies")],
    },
    CommandSpec {
        id: "request.get",
        description: "Inspect a request of the open collection",
        params: &[PATH],
    },
    CommandSpec {
        id: "request.create",
        description: "Create a new request file",
        params: &[
            p("name", "string", true, "Request name"),
            p(
                "folder",
                "string",
                false,
                "Folder relative to the root (default: root)",
            ),
            p("method", "string", false, "HTTP method (default GET)"),
            p("url", "string", false, "URL"),
        ],
    },
    CommandSpec {
        id: "request.save",
        description: "Write a request to its .bru file",
        params: &[PATH, p("request", "object", true, "The request to write")],
    },
    CommandSpec {
        id: "request.rename",
        description: "Rename a request (its name and its file)",
        params: &[PATH, p("name", "string", true, "New name")],
    },
    CommandSpec {
        id: "request.move",
        description: "Move a request into another folder of the collection",
        params: &[
            PATH,
            p(
                "folder",
                "string",
                true,
                "Target folder relative to the root (\"\" for the root)",
            ),
        ],
    },
    CommandSpec {
        id: "request.duplicate",
        description: "Copy a request next to it",
        params: &[PATH],
    },
    CommandSpec {
        id: "request.delete",
        description: "Delete a request file",
        params: &[PATH],
    },
    CommandSpec {
        id: "request.run",
        description: "Send a request with the active environment; runs scripts, assertions and tests",
        params: &[
            PATH,
            DRAFT,
            p(
                "vars",
                "object",
                false,
                "Variables for this run only, name to value (see request.vars)",
            ),
            MAX_SECONDS,
            MAX_EVENTS,
        ],
    },
    CommandSpec {
        id: "request.snapshot",
        description: "Send a request and save its response as the snapshot later diffs compare with \
            (.apicraft/snapshots, meant for Git)",
        params: &[
            PATH,
            p(
                "ignore",
                "array",
                false,
                "Paths diffs leave out, e.g. res.body.createdAt or res.body.items[*].id",
            ),
        ],
    },
    CommandSpec {
        id: "request.diff",
        description: "Send a request and compare the response with its snapshot, field by field",
        params: &[
            PATH,
            p(
                "ignore",
                "array",
                false,
                "More paths to leave out for this diff",
            ),
        ],
    },
    CommandSpec {
        id: "collection.diff",
        description: "Diff every request that has a snapshot (all, or one folder's)",
        params: &[p(
            "folder",
            "string",
            false,
            "Folder relative to the root (default: all)",
        )],
    },
    CommandSpec {
        id: "request.suggest_assertions",
        description: "Send a request and suggest assertions that hold for its response: status \
            and field types",
        params: &[
            PATH,
            p(
                "save",
                "boolean",
                false,
                "Add the new ones to the request file",
            ),
        ],
    },
    CommandSpec {
        id: "request.vars",
        description: "The {{variables}} a request reads and the values they have now",
        params: &[PATH],
    },
    CommandSpec {
        id: "request.run_file",
        description: "Send a standalone .bru file outside any collection",
        params: &[
            p("path", "string", true, "Path to a .bru file"),
            p("vars", "object", false, "Variables, name to value"),
            MAX_SECONDS,
            MAX_EVENTS,
        ],
    },
    CommandSpec {
        id: "request.curl",
        description: "Show a request as a curl command, variables filled in",
        params: &[PATH, DRAFT],
    },
    CommandSpec {
        id: "history.list",
        description: "Requests sent in this session, newest first",
        params: &[],
    },
    CommandSpec {
        id: "agent.policy",
        description: "Show the agent policy (apicraft.policy.json) for the active environment",
        params: &[],
    },
    CommandSpec {
        id: "agent.activity",
        description: "Commands agents ran through MCP or the control channel, newest first: which \
            agent, the requests sent, what was blocked and why, and what a person approved",
        params: &[p(
            "limit",
            "integer",
            false,
            "How many entries (default 50)",
        )],
    },
    CommandSpec {
        id: "agent.compare",
        description: "Compare the response of an agent's request with that of its previous run, \
            both without the values the activity log leaves out",
        params: &[p(
            "id",
            "string",
            true,
            "Id of a request in agent.activity that is comparable",
        )],
    },
    CommandSpec {
        id: "agent.approvals",
        description: "Agent requests waiting for a person's approval",
        params: &[],
    },
    CommandSpec {
        id: "agent.approve",
        description: "Let a waiting agent request go out (people only, not agents)",
        params: &[p("id", "string", true, "Approval id from agent.approvals")],
    },
    CommandSpec {
        id: "agent.deny",
        description: "Refuse a waiting agent request (people only, not agents)",
        params: &[
            p("id", "string", true, "Approval id from agent.approvals"),
            p("reason", "string", false, "Why, shown to the agent"),
        ],
    },
];

/// The spec of the command `id`.
#[must_use]
pub fn command_spec(id: &str) -> Option<&'static CommandSpec> {
    COMMAND_CATALOG.iter().find(|c| c.id == id)
}
