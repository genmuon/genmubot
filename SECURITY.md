# Security Policy

## Supported Versions

Security fixes are released on the latest minor version of Genmubot. Users should keep both the desktop client and bundled server updated to the most recent release.

## Reporting a Vulnerability

**Please do not open public GitHub issues for suspected security vulnerabilities.**

Instead, report vulnerabilities privately through GitHub Security Advisories (`Security` -> `Advisories` -> `New draft security advisory` on this repository).

Please include:
- A clear description of the vulnerability and affected component(s) (e.g., `server`, `client-rune`, `widget`, `connectors`, `mail`).
- Step-by-step reproduction instructions or a minimal proof of concept.
- Potential impact and any suggested remediation.

## What to Expect

- We aim to acknowledge new reports within **72 hours**.
- We will coordinate a fix and disclosure timeline with you before publishing any advisory.
- Please avoid accessing other users' data, disrupting hosted infrastructure, or testing against third-party services without authorization.

## Security Design Overview

Genmubot is designed around local-first execution and owner consent. The exact trust model, including what approval does **not** stop, is in [docs/security.md](docs/security.md).
- The personal server's HTTP API binds to loopback (`127.0.0.1`) only. Direct screen video between the owner's own computers opens a UDP (QUIC) socket on all interfaces while a session runs, pinned to the peer's key.
- Chat messages and attachments containing recognizable keys (API keys, tokens, private keys) are refused before they reach a bot, and imported CLI transcripts are scanned and redacted. Saved credentials live in mode `0600` files or OS-protected stores and are never passed to a bot. Tool output that a CLI engine reads itself (for example a `cat .env` the bot runs) goes to that engine's model provider as-is.
- Access tiers decide what needs approval. New bots the owner creates start on **Full** (**Read-only** on Windows), where a bot runs as the server's OS account and can approve its own actions, so approval there guards against mistakes, not against a bot. **Workspace** and **Read-only** bots need the owner's approval for connector writes, GitHub pushes, and commands outside their sandbox. Bots installed from the market start on Workspace.
- Widget network and data access always require approval. QuickJS widgets run inside a bounded, DOM-less, fetch-less sandbox with strict per-call CPU and memory limits.
