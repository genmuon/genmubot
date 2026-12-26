# Motion

This page is also the full version of the "Motion" section in the app design system "Genmubot UI" (claude.ai/artifact/BNov6FtBnCHvfAUJbLyYjD) and in the website design system (claude.ai/artifact/Pxe1yYV8nP8FSCNikpLETL). Where the three disagree, this page wins.

Genmubot draws on [yui540/css-animations](https://github.com/yui540/css-animations). Use motion to
show what changed and keep the next action easy to find. Reserve decorative loops for scenes.
The CSS examples below apply to the website. The native client uses Rune.

### Native controls and navigation

- Use the existing curves in `client-rune/src/view/motion.rs` for press, hover and selection.
  Animate the highlight inside a stable target. A held tab can lift without moving its neighbours.
- Keep the page surface and title controls in place. Switch content without fading through a
  blank frame. A short offset can show the direction of travel. Preserve the selection animation
  inside a page. Apply instant changes only to the subtree that would show stale content.
- Honour `s.motion.reduced_motion()` for custom transitions. Show the destination immediately
  and keep the same actions and focus. Test entering, leaving and changing direction mid-flight,
  including the first frame. Check for a clipped ring, stale overlay or doubled text.

## 1. Techniques you can use

- **Several keyframe stages in a row.** List several stages in one `animation`, write each later stage's delay as `calc(var(--delay, 0s) + 1.1s)`, and use `both` and `forwards` to hold the first and last frames.
- **Parameters in variables.** Variables such as `--delay`, `--x`, `--y` and `--r` let one `@keyframes` serve several elements; compute staggered timing with `:nth-child` or `--i`.
- **One layer per motion.** The outer layer moves and the inner one spins, or use the separate `translate`, `rotate` and `scale` properties, so two motions never overwrite each other.
- **Overshoot, then settle.** Swing back and forth with shrinking amplitude (for example `-18deg → 0 → -2deg → 0 → -1deg → 0`); when popping in, grow past the size and fall back (`scale(0) → 1.6 → 1.04 → 1.1 → 1.04`).
- **Squash and stretch** (`scale(1.45, 0.7)`), **perspective flips** (`perspective`, `rotateX`, `rotateY`), **`clip-path` and `mask` wipes**, **`stroke-dasharray` line drawing**, **ripples, particles, sparkles**.
- **New moves for the robot and the kitty.** Add them to the move tables of `BotFace` and `Crew` (`data-trick`, `bf-*` keyframes); don't draw a separate robot anywhere else.

yui540's code may be reused directly. When copying or distributing a copy or a substantial portion of the upstream code, keep the complete [original MIT license](https://github.com/yui540/css-animations/blob/main/LICENSE) with it, including the copyright and permission notices. Borrowing only the technique needs no upstream license. When reusing code, put a one-line source comment above it.

```css
/* Adapted from yui540/css-animations 2026-06-07/tips-2.html, MIT License, Copyright (c) 2026 yui540 */
```

His curves and durations can stay as they are; there is no need to force them onto the tokens below.

## 2. Durations and curves

| Tier | Token | Where |
| --- | --- | --- |
| Direct response | `--ui-motion-press` to `--ui-motion-control` (60–260ms) | Press, hover, toggles, menus. Feedback that follows the hand must be fast; this tier does not change |
| Performance | `--ui-motion-play` (800ms), usually no more than 1.2 seconds | One-off results: copied, approved, pinned, favorited, a shake on error, a new message arriving |
| Scene | `--ui-motion-scene` (1.6s), may be longer and may loop | Loading, waiting, empty states, the kitty's visits, the website hero, color bands and easter eggs |

| Curve | Value | Good for |
| --- | --- | --- |
| `--ui-ease-snap` | `cubic-bezier(0.87, 0.05, 0.02, 0.97)` | Wipes, masks, transitions |
| `--ui-ease-brake` | `cubic-bezier(0, 0.7, 0.6, 1)` | Rushing in and stopping hard |
| `--ui-ease-pop` | `cubic-bezier(0.71, 0, 0.23, 0.99)` | Pop-ins, ripples, zooms |
| `--gm-ease-ios-out`, `--gm-ease-ios-spring` | From Iris | Controls that follow the hand |

## 3. Baseline rules

1. **Reduced motion.** When the system has `prefers-reduced-motion: reduce` on, show the last frame directly: write `animation: none` in CSS (or restyle to the last frame), and ask `moves()` first in JS. Loops stop. Rapidly repeating flashes must meet [WCAG 2.2 2.3.1](https://www.w3.org/WAI/WCAG22/Understanding/three-flashes-or-below-threshold.html).
2. **Never block the user.** While an animation plays, buttons still work and text can still be read. Decorative layers (particles, sparkles, ripples) get `pointer-events: none` and `aria-hidden`. Never delay a request, a page change or focus to wait for an animation to finish. A button people need to press must not itself move for more than 260ms, or neither users nor e2e tests can hit it.
3. **No jank.** Animate only `transform`, `opacity`, `clip-path`, `mask`, `filter` and `stroke-*` where possible. `width`, `height`, `top` and `left` may only move inside small icons with a fixed size and `contain: layout`, and must never push the surrounding layout. Loops belong only to the scene tier, and stop when the page is hidden or off screen (`content-visibility: auto` or `animation-play-state: paused`).
4. **Glass.** Never put `clip-path`, `mask`, `filter`, `perspective` or `will-change` on an ancestor of `.ui-glass`: they break the glass refraction. Children inside the glass may move freely.
5. **Color.** Colors that stay on screen follow the usual rules: the app has a single accent color, the theme color `--ui-accent` (components don't write `--gm-iris` directly), and the website uses only its six flat color blocks. Particles and sparkles that disappear within a second may use the robot's six body colors (`#12897f`, `#f2701d`, `#25338f`, `#d9333f`, `#e0408a`, `#5a35d6`) and `--gm-success` in the app. The website still has no glow and no gradients.
6. **Related tests pass.** Run only the affected motion/interaction tests; the full Web/e2e suite runs once per release batch. Screenshot e2e tests call `page.emulateMedia({ reducedMotion: "reduce" })` before capturing.

### Native bookmark rail

The glyph can travel from the retiring pane to its shelf slot for 340 ms. The keyed button stays at its actual destination and remains interactive. Match by workbench session and visible bookmark or stack, so scrolling and zoom use the measured destination. Skip the flight and preview entrance under reduced motion. A passing pointer only widens the name after the 135 ms dwell, or 300 ms while a hover preview or list is open. Resting for 735 ms opens the preview; the Bot list's bookmark only shows its name.

Follow the [contribution guide](../CONTRIBUTING.md) for verification and review.
