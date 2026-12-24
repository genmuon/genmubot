# Genmubot Personal Edition

- Read [the product rules](docs/PRODUCT.md) before adding or removing a feature, and [the design rules](docs/DESIGN.md) before changing a screen.
- Keep a local source build usable without an account. Use the existing [extension points](docs/open-core-architecture.md) for optional integrations. Keep commercial dependencies and feature gates out of this tree.
- Work on a branch. Run the app with a temporary `HOME` and an unused `GENMUBOT_PORT` so tests cannot attach to a running workbench. Keep credentials, private paths and real user data out of fixtures, logs and PRs.
- Start with the failing behavior. Test the fix against the actual implementation and record the invariant in [docs/properties.md](docs/properties.md). For a renamed entry or button, update the [assistant manual](server/src/cat/manual.md) and translations together.
- Run `python3 scripts/check-quick.py` and the [affected crate checks](CONTRIBUTING.md#local-development--verification). For client and server changes, also use the app by the [verify steps](.claude/skills/verify/SKILL.md), at wide and narrow sizes. Report the tested commit, commands, results and any missing coverage in the PR.
- Release notes cover every merged PR. Before `scripts/bump.py patch`, give each PR's number in the `prs` of the line in `client-rune/release-notes.json` that tells users about it, or in the top-level `quiet` list when users cannot notice the change. There is no limit on the number of lines. The script stops while a PR is missing.
- Keep releases and deployments separate from development. A passing check does not authorize a merge or publication.
