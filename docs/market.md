# Market

The Market › Assistants page is a free Bot sharing gallery: people publish their Bots for others to browse, acquire for free, install, update, and review. Acquiring a Bot gives the user a sandboxed copy of the Bot's instructions and optional routines/islands, not the author's Bot, and it cannot be re-published. There are no Bot prices, rentals, orders, commissions, refunds, or gift codes.

Genmu Account sign-in and Genmubot's own Personal/Team app subscription billing remain separate from the Bot gallery. Without `GENMUBOT_MARKET_URL`, a Genmubot uses an embedded copy of the market service at `/market` with a single local owner account so you can try the full publish/acquire/install flow locally.

Every Genmubot runs on its owner's machine and cannot reach the others, so listings, licenses, authors, and reviews live in one shared service: `server/src/market_server.rs`, run with `genmubot market`. The native panel is the entire storefront; there is no separate store website.

## Who can do what

Everything happens inside Market › Assistants (`view/market/sheet.rs`, a Workbench card as Company is): nothing opens another page. A Genmubot holds one token and does all of it through `/v1`: browse, acquire for free, publish, list or unlist, edit author profile, review, and report. The built-in market issues that token itself when the program starts. A shared market issues it at sign-in.

The only HTML pages are `/signin` and `/admin`, for whoever operates a shared market. The built-in market approves listings automatically because nobody else browses it.

## The gallery

Every listing in Market › Assistants is free.

Opening a listing shows everything short of the instructions themselves: approval rate, holders, publish/update dates, version count, engine, requested capabilities, file/routine/island names, author profile, and reviews. Author, details, and reviews are folded disclosures.

**Authors** have an avatar and links to LinkedIn, Facebook, X, and GitHub, stored on the account and shown on their listings. Links must use `https` on that network's domain; avatars are PNG, JPEG, or WebP up to 48 KB (resized by the client).

**Reviews** are good or bad with optional text, one per person, which can be updated. Only someone who acquired and installed the Bot themselves can leave a review, and not the author. The built-in market lets its single owner account review its own Bot for local testing.

## What travels

`server/src/bot_package.rs` is one JSON package: name, avatar, requests, `AGENTS.md`, `skills/*.md`, routines, and islands. `MEMORY.md` is included only if the author opts in. Whether the Bot requests network access is also off by default. Nothing else gets in, at either end, because a CLI executes what `.claude/`, `.codex/`, and `.mcp.json` say. A package with a detected credential or a Claude `@` import that leaves the folder is refused. Validation runs on the author's machine, on the market server, and again on install.

The main Bot, a Bot in the owner's own folder, and a Bot installed from the market cannot be packed. The market refuses a listing whose `AGENTS.md` is byte-identical to one already published by another author.

Installing writes sandbox restrictions first and the author's files last, so a failure can never leave untrusted instructions running without restrictions; a Bot that fails to unpack is deleted.

The market signs every package it serves with Ed25519 and Genmubot verifies the signature before installing.

## A bot from the market

It is someone else's instructions running on the owner's machine, so unlike the owner's own Bots it starts locked down.

| | Default | Who can change it |
| --- | --- | --- |
| Access | Workspace | The owner. Full needs its own confirmation and an update drops it again |
| Network | Off, including search | The owner, at install or in the Bot's details |
| Owner's home folder | Closed, apart from its own folder | Nobody, below Full |
| Connectors | None | The owner |
| Computer control | Off | The owner |
| Routines | Created off, including ones it adds later | The owner |
| Its islands | Can't reach the network while the Bot is offline | Follows the network switch |
| Engine | Claude or Codex | Never Cursor, which has no sandbox |

Before every run `.claude/`, `.codex/`, `.cursor/`, `.agents/`, and `.mcp.json` are deleted from its folder and `CLAUDE.md` is rewritten, because a CLI acts on those before any sandbox starts and the Bot can write them. Codex would start the owner's own MCP servers, so each is turned off for that run. It cannot be the main Bot and cannot be packed. A `.genmubot.json` file imported from a friend is treated identically.

An update replaces only the files that came with the Bot and never its memory. Routines and islands from a newer version do not arrive automatically. When the market blocks a listing, every Genmubot notices within the hour and pauses the Bot until its owner explicitly chooses to resume.

## Before a public market

- Host it behind TLS with a domain, and set `GENMUBOT_MARKET_URL` for every Genmubot.
- Configure Genmu Account sign-in (`Accounts::Genmu`); never set `GENMUBOT_MARKET_TEST` in production.
- Build the public market's verifying key into the app.
- Rate-limit sign-in, publishing, reports, and reviews.
- Give operators a way to remove abusive reviews and avatars.

## Known limits

- A user who enables network access for a market Bot may have conversation content sent to external hosts. The install form warns about this.
- Codex still reads the owner's `~/.codex/AGENTS.md`, so a market Bot sees those instructions.
- Listing review is human review of a package; instructions can still be crafted to look benign.
- `/tmp` is shared with the owner's other Bots.

## Skills

The Market's third page, Skills, lists every Bot's skills: the Markdown pages in its `skills/` folder, read fresh by `GET /api/skills` (`server/src/skills.rs`), grouped by Bot. A row opens the page in Space (`space::show`). Pasting a GitHub link in the search box offers Add to <Bot>: `POST /api/skills/github` takes `https://github.com/{owner}/{repo}/blob/{ref}/{path}.md`, or `…/tree/{ref}/{folder}` for its `SKILL.md`, fetches the raw file from raw.githubusercontent.com (no redirects, at most 64 KB, the most Space opens and saves for a skill; UTF-8) and writes `skills/<name>.md` without replacing one that is there. Only the single Markdown instruction page (`.md` or `SKILL.md`) is imported; companion scripts and other files in the same folder are not downloaded. Private repositories are not read.
