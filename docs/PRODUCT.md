# Product

What Genmubot is for, and how to choose when a change could go two ways. Features are listed in
the [README](../README.md), names in [product terms](product-terms.md), looks in
[DESIGN.md](DESIGN.md).

## What it is

A native desktop workbench where long-lived Bots do real work with the AI subscriptions and API
keys a person already has. It runs on their machine and their data stays there.

The person using it may never have written code. They should be able to install it, connect one
model and give a Bot its first job without reading anything.

## How to choose

1. **It works for someone who is not technical.** Chat, files, widgets and routines need no
   technical words. A tool that needs a repository, a pull request, source code or a local
   preview belongs in Developer mode, which is off on a new device. A feature that serves both
   keeps its plain entry and puts only the technical part there. A PR for a new feature says
   which it is and why. Developer mode decides what is shown; permissions and approvals apply
   either way.
2. **The owner decides.** A Bot asks before it writes, sends, spends or deletes, and shows exactly
   what it is about to do. Answers, files and unsent words are never lost, whatever fails.
3. **Say what is true.** Show the real state and the real reason. Waiting, failed and stopped look
   different, and nothing claims to be done before it is. A failure says what to do next.
4. **Local first.** A source build is complete without an account. Anything that leaves the
   machine is optional and says so. See [security](security.md) for the exact boundaries.
5. **One way to do one thing.** Before adding an entry, setting or page, look for the one that
   exists. When something replaces another, the old one goes, with its state, API and words.
6. **Native.** The client is Rune on macOS, Windows and Linux. There is no web workbench. What
   works on one system is checked on the others or reported as not checked.
7. **It speaks the person's language.** A new string comes with every language in
   `shared/locales`, and the layout holds the longest one.
8. **Quiet, with some play.** The interface stays out of the way of the conversation. The robots
   and the kitty may be funny; buttons, prices and errors are plain.

## Not planned

- Limits on Bots, groups or widgets in local use.
- Commercial features or switches for them in this repository; see
  [open-core architecture](open-core-architecture.md).
- Widgets that reach below the sandbox. They draw with Genmubot's own parts, and a new ability is
  added one part at a time.

## Handing over work

Describe the result and how to tell that it is reached, for a whole class of problem: "no control
in the client is cut off in any language at 480 points", not one button. Then find every case, fix
the cause, and leave a check that fails if it comes back ([properties](properties.md)).
