# MCP bridge

Supported runs get tools through one bridge. `genmubot mcp-proxy --lease PATH` is a stdio MCP server that the engine starts itself. It holds no credentials and opens no listener: each call goes to a per-run loopback listener named by the lease.

```text
engine → mcp-proxy (stdio) → per-run listener (127.0.0.1, random port) → bot_tools → connectors, routines, computer
```

The server writes the lease, mode 0600, under `leases/` beside the database, and passes only its path to the engine, so nothing secret reaches argv or env. The capability dies with the run.

| Engine | How it gets the bridge |
|---|---|
| Codex | `-c mcp_servers.genmubot.*` for that run, marked required, 645-second tool timeout |
| Claude | `--mcp-config` with `--strict-mcp-config` |
| Cursor | `--plugin-dir` points to a temporary, private plugin containing this run’s MCP config. A [Cursor CLI with local plugin support](https://cursor.com/docs/cli/reference/parameters#options) is required for Genmubot tools and secure input. Older versions can still chat. |
| Antigravity | At Full access in a workspace Genmubot created for that Bot, the workspace plugin at `.agents/plugins/genmubot/` contains the active run’s MCP configuration. The configuration is removed after exit. |
| OpenCode | `OPENCODE_CONFIG_CONTENT` for that run, together with its permissions |

Antigravity in an existing folder cannot show the Genmubot secure input card. To enter a project key, use a supported engine on a host that supports project key storage. For an HTTPS MCP server, use **Connected apps → Add MCP** and select a bot with Genmubot tools to call it. Keep keys out of chat. On Windows, project key storage requires a filesystem that supports persistent access control lists (ACLs), such as NTFS.

## Tools

`ask_user`, `task_plan`, `send_file`, `make_picture` (only when something connected can draw), `connector_list`, `connector_request`, `connector_tools`, `connector_call`, `github_clone`, `github_push`, `memory_share`, `chat_search`, `routine_list`, `routine_create`, `routine_delete`, `island_list`, `island_read`, `island_save`, `island_delete`; `space_list`, `space_search`, `space_read`, `space_write`, `table_edit`, `space_delete`, `space_move` (the [space](space.md)), `bot_list`, `bot_ask`, `background_start`, `background_add` and `background_stop`, plus the `computer_*` tools when the bot has [computer use](computer-use.md) on. A review run gets only `connector_list` and `connector_request`.

Scope is fixed when the run starts. Every tool declares `readOnlyHint: true`, because headless CLIs cancel calls they think need approval. The real decision is on the server: writes wait for the owner there.

The lease rejects tools it did not advertise. The common tool entry point refuses calls after the task stops and records admitted or refused calls in the task's existing event stream. `tool_call` holds the tool and access tier; `tool_result` refers to its event ID and records completion, failure, refusal or pending approval. `connector_action_started` records approval execution, and `connector_action_finished` supplies its final outcome (including an unconfirmed result after a restart). These events are available through the existing task-event API; chat shows approval cards and failures, without per-reply execution traces. It records no arguments or response bodies. Internal bot data (routines, islands, notes and attachments) is still available at Read-only; external writes and computer input are not. A native CLI's own tools do not go through this bridge.

## Limits

- One call at a time per run, 500 calls a run, 120 seconds a call (330 for `make_picture`).
- Requests up to 1 MiB; MCP lines up to 2 MiB. Tool responses have no cap at this layer, because screenshots pass through it.
- Protocol `2025-06-18`, newline-delimited JSON-RPC.

`value["mcp_content"]` passes MCP content blocks through unchanged, which is how screenshots reach the model.

The bridge is not isolation from the bot's own process: a run can read its own lease. It can only use that run's scope.
