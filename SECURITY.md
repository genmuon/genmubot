# Security Policy

## Supported Versions

Security fixes are released on the latest minor version of Genmubot. Users should keep both the desktop client and bundled server updated to the most recent release.

## Verify downloads

For Personal Edition releases that include `Genmubot-Personal.sigstore.json`, download your installer and that bundle from the **same release**. Set `TAG` to the release tag (including the `v`) and `FILE` to the installer path. Run these commands with a current [GitHub CLI](https://cli.github.com/).

```sh
gh release verify-asset "$TAG" "$FILE" --repo genmuon/genmubot
gh attestation verify "$FILE" --repo genmuon/genmubot \
  --bundle Genmubot-Personal.sigstore.json \
  --signer-workflow genmuon/genmubot/.github/workflows/release.yml \
  --source-ref "refs/tags/$TAG" --deny-self-hosted-runners
```

Both checks must pass before installation. The first confirms the downloaded file is an asset of that immutable release. The second verifies that the file matches a build attested by this repository's release workflow for that tag. The same bundle covers `SHA256SUMS` and all eight packages. Older releases provide checksums only.

GitHub provenance is separate from OS publisher signatures. The community macOS app is ad hoc signed and has no Apple notarization. Windows and Linux packages have no publisher signature. Company-signed installers are distributed through [genmubot.com](https://genmubot.com).

## Reporting a Vulnerability

**Please do not open public GitHub issues for suspected security vulnerabilities.**

Use [Report a vulnerability](https://github.com/genmuon/genmubot/security/advisories/new) to send a private report to the maintainers.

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
- Access tiers decide what needs approval. New bots the owner creates start on **Full** (**Read-only** on Windows), where a bot runs as the server's OS account and can approve its own actions, so approval there guards against mistakes, not against a bot. **Workspace** and **Read-only** bots need the owner's approval for connector writes, GitHub pushes, and commands outside their sandbox.
- Widget network and data access always require approval. QuickJS widgets run inside a bounded, DOM-less, fetch-less sandbox with strict per-call CPU and memory limits.
