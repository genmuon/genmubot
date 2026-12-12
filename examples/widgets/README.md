# Genmubot Widget Examples

Open-source widget examples built on top of the Genmubot QuickJS widget runtime (`widget/prelude.js`).

## `board-games.js`

Complete, self-contained rules, AI opponents, 15-locale status strings, and save/restore support for 9 board games built on top of the built-in `board()` primitive:

- `chess()` — Chess (castling, en passant, promotion, checkmate/stalemate/50-move/insufficient material)
- `xiangqi()` — Xiangqi (Chinese Chess)
- `shogi()` — Shogi (drops, promotion prompt, nifu/uchifuzume checks)
- `go(size = 9)` — Go (capture, ko, suicide check, Chinese scoring)
- `gomoku(size = 15)` — Gomoku
- `reversi()` — Reversi / Othello
- `checkers()` — English Draughts / Checkers
- `connect4()` — Connect Four
- `tictactoe()` — Tic-Tac-Toe

### Usage

Load `board-games.js` ahead of a widget (as `web/src/site/demo/widgetWorker.ts` does for the interactive demo) or paste the desired game engine directly into a widget script (within the 256 KB widget code budget) and publish it to the free market:

```js
let g = null;
widget({
  view: ({ kept }) => {
    g ??= chess(kept?.game);
    const save = () => keep({ game: g.save() });
    return card(
      { source: "Chess · White", title: g.status().text },
      g.view({
        you: "w",
        move: () => {
          const reply = g.ai();
          if (reply) g.play(reply);
          save();
        },
      }),
      columns(
        button("Undo", () => { g.undo(2); save(); }),
        button("New Game", () => { g = chess(); save(); }),
      ),
    );
  },
});
```
