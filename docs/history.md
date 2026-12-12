# AI Migration & Local CLI Chats

Genmubot lets personal users migrate context, memories, rules, and conversations from other AI tools into a new Bot inside the **Create new Bot → Migrate from another AI** panel. Every migration goes through the same secret-scanning, redaction, and Bot self-summarization pipeline.

## Three Migration Layers

1. **Paste memory** — Universal zero-friction path for ChatGPT, Claude, Gemini, DeepSeek, or any AI assistant. Includes a one-click copyable export prompt so the user can ask their old AI for a structured Markdown summary and paste it straight in.
2. **Import file** — Parses standard exports and rule files without brittle internal SQLite scraping:
   - **ChatGPT export**: official `.zip` archive or `conversations.json`
   - **Claude.ai export**: official `.zip` archive, `conversations.json`, or `memories.json`
   - **Project/Agent rules & Markdown**: `CLAUDE.md`, `AGENTS.md`, `.cursorrules`, `*.md`, `*.txt`, `*.mdc`
   - **Open community JSON schema** (`genmubot-migration`): `{ "version": 1, "source": "...", "memory": "...", "instructions": "...", "conversations": [{ "title": "...", "messages": [{ "role": "user"|"assistant", "text": "...", "at": "..." }] }] }`
3. **Local CLI** — Read-only inspection of stable JSONL session logs on the machine (`~/.codex` and `~/.claude`; respects `CODEX_HOME` and `CLAUDE_CONFIG_DIR`). Reading runs no CLI and calls no model.

| Engine | Source |
|---|---|
| Codex | The `threads` table in Codex's state database, then each thread's rollout JSONL |
| Claude Code | `~/.claude/projects/**/*.jsonl` |

Chats run from Genmubot's own workspaces, and other automated runs, are hidden unless asked for.

## Upgrade to a Bot

1. **Preview.** The server parses every selected input (pasted memory, uploaded files, and/or local CLI transcripts) and scans for secrets. It returns a suggested name, engine and permission tier, folders, and each secret by name and mask. Secret values never leave the server, and nothing has run yet.
2. **Permissions.** For CLI chats, the tier is the widest any selected chat ran with (`permissionMode` in Claude, `sandbox_policy` in Codex). Otherwise the Bot defaults to `full`, like any new Bot.
3. **Secrets.** All start unticked. Every secret found, ticked or not, becomes `[密钥 NAME]` in `.genmubot/imported/`. Ticked ones go to `.genmubot/secrets.env` (mode `0600`) in the Bot's own workspace, and `MEMORY.md` names them.
4. **Memory.** The Bot gets `.genmubot/imported/` containing chunked Markdown (~40 KB per file) and `INDEX.md` (batched in ~200 KB groups), plus any CLI/exported memory files. Its first setup runs read each batch into `NOTES.md`, then synthesize `MEMORY.md` and `skills/`.
