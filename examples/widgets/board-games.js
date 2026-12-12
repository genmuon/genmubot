// Example board-game pack for Genmubot widgets: chess(), xiangqi(), shogi(), go(), gomoku(),
// reversi(), checkers(), connect4() and tictactoe(). Built on top of the built-in `board()`
// primitive in widget/prelude.js. See examples/widgets/README.md and docs/widgets.md.
"use strict";
(() => {
  const g = globalThis;
  const locale = g.__locale;
  // Both the native QuickJS host and the website worker use this table.
  const messages = {
    "zh": {
      white: "白方",
      black: "黑方",
      mate: "{0}胜 · 将死",
      shogiMate: "{0}胜 · 将死",
      stalemate: "和棋 · 逼和",
      fifty: "和棋 · 五十步",
      material: "和棋 · 子力不足",
      check: "{0}被将军",
      shogiCheck: "{0}被将军",
      turn: "{0}走",
      red: "红方",
      noMoves: "{0}胜 · 困毙",
      five: "{0}胜 · 五连",
      full: "和棋 · 棋盘已满",
      winScore: "{0}胜 · {1}",
      passed: "{0}停一手 · {1}走",
      pass: "停一手",
      drawScore: "和棋 · {0}",
      skipped: "{0}无处可下 · {1}再走",
      turnScore: "{0}走 · {1}",
      wins: "{0}胜",
      draw: "和棋",
      yellow: "黄方",
      four: "{0}胜 · 四连",
      forty: "和棋 · 四十回合无吃子",
      capture: "{0}走 · 必须吃子",
      sente: "先手",
      gote: "后手",
    },
    "zh-Hant": {
      white: "白方",
      black: "黑方",
      mate: "{0}勝 · 將死",
      shogiMate: "{0}勝 · 將死",
      stalemate: "和棋 · 逼和",
      fifty: "和棋 · 五十步",
      material: "和棋 · 子力不足",
      check: "{0}被將軍",
      shogiCheck: "{0}被將軍",
      turn: "{0}走",
      red: "紅方",
      noMoves: "{0}勝 · 困斃",
      five: "{0}勝 · 五連",
      full: "和棋 · 棋盤已滿",
      winScore: "{0}勝 · {1}",
      passed: "{0}停一手 · {1}走",
      pass: "停一手",
      drawScore: "和棋 · {0}",
      skipped: "{0}無處可下 · {1}再走",
      turnScore: "{0}走 · {1}",
      wins: "{0}勝",
      draw: "和棋",
      yellow: "黃方",
      four: "{0}勝 · 四連",
      forty: "和棋 · 四十回合無吃子",
      capture: "{0}走 · 必須吃子",
      sente: "先手",
      gote: "後手",
    },
    "en": {
      white: "White",
      black: "Black",
      mate: "{0} wins · checkmate",
      shogiMate: "{0} wins · checkmate",
      stalemate: "Draw · stalemate",
      fifty: "Draw · fifty moves",
      material: "Draw · insufficient material",
      check: "{0} in check",
      shogiCheck: "{0} in check",
      turn: "{0} to move",
      red: "Red",
      noMoves: "{0} wins · no moves",
      five: "{0} wins · five in a row",
      full: "Draw · board full",
      winScore: "{0} wins · {1}",
      passed: "{0} passed · {1} to move",
      pass: "Pass",
      drawScore: "Draw · {0}",
      skipped: "{0} cannot move · {1} again",
      turnScore: "{0} to move · {1}",
      wins: "{0} wins",
      draw: "Draw",
      yellow: "Yellow",
      four: "{0} wins · four in a row",
      forty: "Draw · forty moves",
      capture: "{0} to move · must capture",
      sente: "Sente",
      gote: "Gote",
    },
    "ja": {
      white: "白",
      black: "黒",
      mate: "{0}の勝ち · チェックメイト",
      stalemate: "引き分け · ステイルメイト",
      fifty: "引き分け · 50手",
      material: "引き分け · 駒不足",
      check: "{0}にチェック",
      turn: "{0}の番",
      red: "赤",
      shogiMate: "{0}の勝ち · 詰み",
      noMoves: "{0}の勝ち · 手詰まり",
      shogiCheck: "{0}に王手",
      five: "{0}の勝ち · 五目",
      full: "引き分け · 盤が埋まりました",
      winScore: "{0}の勝ち · {1}",
      passed: "{0}がパス · {1}の番",
      pass: "パス",
      drawScore: "引き分け · {0}",
      skipped: "{0}は置けません · {1}の番",
      turnScore: "{0}の番 · {1}",
      wins: "{0}の勝ち",
      draw: "引き分け",
      yellow: "黄",
      four: "{0}の勝ち · 4つ並び",
      forty: "引き分け · 40手",
      capture: "{0}の番 · 取らなければなりません",
      sente: "先手",
      gote: "後手",
    },
    "id": {
      white: "Putih",
      black: "Hitam",
      mate: "{0} menang · skakmat",
      shogiMate: "{0} menang · skakmat",
      stalemate: "Remis · pat",
      fifty: "Remis · aturan 50 langkah",
      material: "Remis · buah tidak cukup",
      check: "{0} terkena skak",
      shogiCheck: "{0} terkena skak",
      turn: "Giliran {0}",
      red: "Merah",
      noMoves: "{0} menang · lawan tak bisa melangkah",
      five: "{0} menang · lima beruntun",
      full: "Remis · papan penuh",
      winScore: "{0} menang · {1}",
      passed: "{0} lewat · giliran {1}",
      pass: "Lewat",
      drawScore: "Remis · {0}",
      skipped: "{0} tak bisa melangkah · giliran {1} lagi",
      turnScore: "Giliran {0} · {1}",
      wins: "Pemenang: {0}",
      draw: "Remis",
      yellow: "Kuning",
      four: "{0} menang · empat beruntun",
      forty: "Remis · 40 giliran tanpa tangkapan",
      capture: "Giliran {0} · wajib menangkap",
      sente: "Sente",
      gote: "Gote",
    },
    "de": {
      white: "Weiß",
      black: "Schwarz",
      mate: "{0} gewinnt · Schachmatt",
      shogiMate: "{0} gewinnt · Schachmatt",
      stalemate: "Remis · Patt",
      fifty: "Remis · 50-Züge-Regel",
      material: "Remis · unzureichendes Material",
      check: "{0} steht im Schach",
      shogiCheck: "{0} steht im Schach",
      turn: "{0} am Zug",
      red: "Rot",
      noMoves: "{0} gewinnt · Gegner ohne Zug",
      five: "{0} gewinnt · Fünferreihe",
      full: "Remis · Brett voll",
      winScore: "{0} gewinnt · {1}",
      passed: "{0} passt · {1} am Zug",
      pass: "Passen",
      drawScore: "Remis · {0}",
      skipped: "{0} ohne Zug · {1} erneut am Zug",
      turnScore: "{0} am Zug · {1}",
      wins: "{0} gewinnt",
      draw: "Remis",
      yellow: "Gelb",
      four: "{0} gewinnt · Viererreihe",
      forty: "Remis · 40 Züge ohne Schlagen",
      capture: "{0} am Zug · Schlagzwang",
      sente: "Sente",
      gote: "Gote",
    },
    "es": {
      white: "Blancas",
      black: "Negras",
      mate: "Victoria: {0} · jaque mate",
      shogiMate: "Victoria: {0} · jaque mate",
      stalemate: "Tablas · ahogado",
      fifty: "Tablas · regla de los 50 movimientos",
      material: "Tablas · material insuficiente",
      check: "{0} en jaque",
      shogiCheck: "{0} en jaque",
      turn: "Turno: {0}",
      red: "Rojas",
      noMoves: "Victoria: {0} · rival sin jugadas",
      five: "Victoria: {0} · cinco en línea",
      full: "Tablas · tablero lleno",
      winScore: "Victoria: {0} · {1}",
      passed: "Pasan {0} · juegan {1}",
      pass: "Pasar",
      drawScore: "Tablas · {0}",
      skipped: "{0} sin jugada · repiten {1}",
      turnScore: "Turno: {0} · {1}",
      wins: "Victoria: {0}",
      draw: "Tablas",
      yellow: "Amarillas",
      four: "Victoria: {0} · cuatro en línea",
      forty: "Tablas · 40 turnos sin capturas",
      capture: "Turno: {0} · captura obligatoria",
      sente: "Sente",
      gote: "Gote",
    },
    "fr": {
      white: "Blancs",
      black: "Noirs",
      mate: "Victoire : {0} · échec et mat",
      shogiMate: "Victoire : {0} · échec et mat",
      stalemate: "Nulle · pat",
      fifty: "Nulle · règle des 50 coups",
      material: "Nulle · matériel insuffisant",
      check: "{0} en échec",
      shogiCheck: "{0} en échec",
      turn: "Au trait : {0}",
      red: "Rouges",
      noMoves: "Victoire : {0} · adversaire bloqué",
      five: "Victoire : {0} · cinq alignés",
      full: "Nulle · plateau plein",
      winScore: "Victoire : {0} · {1}",
      passed: "Les {0} passent · au trait : {1}",
      pass: "Passer",
      drawScore: "Nulle · {0}",
      skipped: "{0} sans coup · les {1} rejouent",
      turnScore: "Au trait : {0} · {1}",
      wins: "Victoire : {0}",
      draw: "Nulle",
      yellow: "Jaunes",
      four: "Victoire : {0} · quatre alignés",
      forty: "Nulle · 40 tours sans prise",
      capture: "Au trait : {0} · prise obligatoire",
      sente: "Sente",
      gote: "Gote",
    },
    "it": {
      white: "Bianco",
      black: "Nero",
      mate: "Vince {0} · scacco matto",
      shogiMate: "Vince {0} · scacco matto",
      stalemate: "Patta · stallo",
      fifty: "Patta · regola delle 50 mosse",
      material: "Patta · materiale insufficiente",
      check: "{0} sotto scacco",
      shogiCheck: "{0} sotto scacco",
      turn: "Tocca a {0}",
      red: "Rosso",
      noMoves: "Vince {0} · nessuna mossa per l’avversario",
      five: "Vince {0} · cinque in fila",
      full: "Patta · scacchiera piena",
      winScore: "Vince {0} · {1}",
      passed: "{0} passa · tocca a {1}",
      pass: "Passa",
      drawScore: "Patta · {0}",
      skipped: "{0} senza mosse · tocca di nuovo a {1}",
      turnScore: "Tocca a {0} · {1}",
      wins: "Vince {0}",
      draw: "Patta",
      yellow: "Giallo",
      four: "Vince {0} · quattro in fila",
      forty: "Patta · 40 turni senza prese",
      capture: "Tocca a {0} · presa obbligatoria",
      sente: "Sente",
      gote: "Gote",
    },
    "nl": {
      white: "Wit",
      black: "Zwart",
      mate: "{0} wint · schaakmat",
      shogiMate: "{0} wint · schaakmat",
      stalemate: "Remise · pat",
      fifty: "Remise · vijftigzettenregel",
      material: "Remise · onvoldoende materiaal",
      check: "{0} staat schaak",
      shogiCheck: "{0} staat schaak",
      turn: "{0} aan zet",
      red: "Rood",
      noMoves: "{0} wint · tegenstander kan niet zetten",
      five: "{0} wint · vijf op een rij",
      full: "Remise · bord vol",
      winScore: "{0} wint · {1}",
      passed: "{0} past · {1} aan zet",
      pass: "Passen",
      drawScore: "Remise · {0}",
      skipped: "{0} kan niet zetten · {1} is weer aan zet",
      turnScore: "{0} aan zet · {1}",
      wins: "{0} wint",
      draw: "Remise",
      yellow: "Geel",
      four: "{0} wint · vier op een rij",
      forty: "Remise · 40 beurten zonder slag",
      capture: "{0} aan zet · slaan verplicht",
      sente: "Sente",
      gote: "Gote",
    },
    "pl": {
      white: "Białe",
      black: "Czarne",
      mate: "Wygrywają {0} · mat",
      shogiMate: "Wygrywają {0} · mat",
      stalemate: "Remis · pat",
      fifty: "Remis · reguła 50 posunięć",
      material: "Remis · niewystarczający materiał",
      check: "Szach: {0}",
      shogiCheck: "Szach: {0}",
      turn: "Ruch: {0}",
      red: "Czerwone",
      noMoves: "Wygrywają {0} · przeciwnik bez ruchu",
      five: "Wygrywają {0} · pięć w rzędzie",
      full: "Remis · pełna plansza",
      winScore: "Wygrywają {0} · {1}",
      passed: "{0} pasują · ruch: {1}",
      pass: "Pasuj",
      drawScore: "Remis · {0}",
      skipped: "{0} bez ruchu · {1} grają ponownie",
      turnScore: "Ruch: {0} · {1}",
      wins: "Wygrana: {0}",
      draw: "Remis",
      yellow: "Żółte",
      four: "Wygrywają {0} · cztery w rzędzie",
      forty: "Remis · 40 tur bez bicia",
      capture: "Ruch: {0} · bicie obowiązkowe",
      sente: "Sente",
      gote: "Gote",
    },
    "pt": {
      white: "Brancas",
      black: "Pretas",
      mate: "Vitória: {0} · xeque-mate",
      shogiMate: "Vitória: {0} · xeque-mate",
      stalemate: "Empate · afogamento",
      fifty: "Empate · regra dos 50 lances",
      material: "Empate · material insuficiente",
      check: "{0} em xeque",
      shogiCheck: "{0} em xeque",
      turn: "Vez de jogar: {0}",
      red: "Vermelhas",
      noMoves: "Vitória: {0} · adversário sem lances",
      five: "Vitória: {0} · cinco em linha",
      full: "Empate · tabuleiro cheio",
      winScore: "Vitória: {0} · {1}",
      passed: "{0} passam · vez das {1}",
      pass: "Passar",
      drawScore: "Empate · {0}",
      skipped: "{0} sem lances · {1} jogam de novo",
      turnScore: "Vez de jogar: {0} · {1}",
      wins: "Vitória: {0}",
      draw: "Empate",
      yellow: "Amarelas",
      four: "Vitória: {0} · quatro em linha",
      forty: "Empate · 40 turnos sem capturas",
      capture: "Vez de jogar: {0} · captura obrigatória",
      sente: "Sente",
      gote: "Gote",
    },
    "ru": {
      white: "Белые",
      black: "Чёрные",
      mate: "Победа: {0} · мат",
      shogiMate: "Победа: {0} · мат",
      stalemate: "Ничья · пат",
      fifty: "Ничья · правило 50 ходов",
      material: "Ничья · недостаточно фигур",
      check: "Шах: {0}",
      shogiCheck: "Шах: {0}",
      turn: "Ход: {0}",
      red: "Красные",
      noMoves: "Победа: {0} · у соперника нет ходов",
      five: "Победа: {0} · пять в ряд",
      full: "Ничья · доска заполнена",
      winScore: "Победа: {0} · {1}",
      passed: "Пас: {0} · ход: {1}",
      pass: "Пас",
      drawScore: "Ничья · {0}",
      skipped: "Нет хода: {0} · снова ходят {1}",
      turnScore: "Ход: {0} · {1}",
      wins: "Победа: {0}",
      draw: "Ничья",
      yellow: "Жёлтые",
      four: "Победа: {0} · четыре в ряд",
      forty: "Ничья · 40 ходов без взятия",
      capture: "Ход: {0} · взятие обязательно",
      sente: "Сэнтэ",
      gote: "Готэ",
    },
    "tr": {
      white: "Beyaz",
      black: "Siyah",
      mate: "{0} kazandı · mat",
      shogiMate: "{0} kazandı · mat",
      stalemate: "Berabere · pat",
      fifty: "Berabere · 50 hamle kuralı",
      material: "Berabere · yetersiz taş",
      check: "{0} şah altında",
      shogiCheck: "{0} şah altında",
      turn: "Sıra: {0}",
      red: "Kırmızı",
      noMoves: "{0} kazandı · rakibin hamlesi yok",
      five: "{0} kazandı · beş taş yan yana",
      full: "Berabere · tahta dolu",
      winScore: "{0} kazandı · {1}",
      passed: "{0} pas geçti · sıra: {1}",
      pass: "Pas geç",
      drawScore: "Berabere · {0}",
      skipped: "{0} oynayamıyor · sıra yine {1}",
      turnScore: "Sıra: {0} · {1}",
      wins: "{0} kazandı",
      draw: "Berabere",
      yellow: "Sarı",
      four: "{0} kazandı · dört taş yan yana",
      forty: "Berabere · 40 tur boyunca taş alınmadı",
      capture: "Sıra: {0} · taş almak zorunlu",
      sente: "Sente",
      gote: "Gote",
    },
    "ko": {
      white: "백",
      black: "흑",
      mate: "{0} 승리 · 외통수",
      shogiMate: "{0} 승리 · 외통수",
      stalemate: "무승부 · 스테일메이트",
      fifty: "무승부 · 50수 규칙",
      material: "무승부 · 기물 부족",
      check: "{0} 체크",
      shogiCheck: "{0} 체크",
      turn: "{0} 차례",
      red: "빨강",
      noMoves: "{0} 승리 · 상대가 둘 곳 없음",
      five: "{0} 승리 · 다섯 개 연결",
      full: "무승부 · 빈칸 없음",
      winScore: "{0} 승리 · {1}",
      passed: "{0} 한 수 쉼 · {1} 차례",
      pass: "한 수 쉬기",
      drawScore: "무승부 · {0}",
      skipped: "{0} 둘 곳 없음 · 다시 {1} 차례",
      turnScore: "{0} 차례 · {1}",
      wins: "{0} 승리",
      draw: "무승부",
      yellow: "노랑",
      four: "{0} 승리 · 네 개 연결",
      forty: "무승부 · 40턴 동안 잡은 말 없음",
      capture: "{0} 차례 · 반드시 잡아야 함",
      sente: "선수",
      gote: "후수",
    },
  };
  function say(key, ...values) {
    const words = messages[locale()] ?? messages.en;
    const phrase = words[key];
    return values.length ? phrase.replace(/\{(\d+)\}/g, (_, index) => values[index]) : phrase;
  }
  const same = (a, b) => a[0] === b[0] && a[1] === b[1];
  const copy = (board) => board.map((row) => row.slice());
  const inside = (rows, cols) => (r, c) => r >= 0 && r < rows && c >= 0 && c < cols;
  const square = (at) => Array.isArray(at) && at.length === 2 && at.every(Number.isInteger);
  const clone = (m) => (m ? parseJSON(stringifyJSON(m)) : null);
  const parseJSON = JSON.parse;
  const stringifyJSON = JSON.stringify;

  // A search that stops at the deadline and answers with the deepest finished depth.
  function search(game, ms, depthLimit) {
    const end = Date.now() + Math.max(1, Math.min(ms, 40));
    const stop = {};
    const base = game.history.length;
    let best = null;
    const root = game.moves();
    if (!root.length) return null;
    const order = (list) => list.sort((a, b) => game.gain(b) - game.gain(a));
    // A side that has to pass moves again: its score keeps its sign.
    const after = (me, depth, alpha, beta, ply) => (game.turn === me ? negamax(depth, alpha, beta, ply) : -negamax(depth, -beta, -alpha, ply));
    const negamax = (depth, alpha, beta, ply) => {
      if (Date.now() > end) throw stop;
      if (depth === 0) return game.score();
      const list = game.moves();
      if (!list.length) return game.dead(ply);
      const me = game.turn;
      for (const m of order(list)) {
        game.make(m);
        const v = after(me, depth - 1, alpha, beta, ply + 1);
        game.unmake();
        if (v >= beta) return v;
        if (v > alpha) alpha = v;
      }
      return alpha;
    };
    order(root);
    for (let depth = 1; depth <= depthLimit; depth++) {
      let alpha = -Infinity;
      let pick = null;
      const me = game.turn;
      try {
        for (const m of root) {
          game.make(m);
          const v = after(me, depth - 1, alpha, Infinity, 1);
          game.unmake();
          if (pick === null || v > alpha) [alpha, pick] = [v, m];
        }
      } catch (e) {
        // Stopped mid-line: take back whatever the search had on the board.
        while (game.history.length > base) game.unmake();
        if (e !== stop) throw e;
        if (depth > 1) break;
      }
      if (pick) {
        best = pick;
        root.splice(root.indexOf(pick), 1);
        root.unshift(pick);
      }
      if (Date.now() > end) break;
    }
    return best ?? root[0];
  }

  // The parts every game shares: playing a legal move, undo, saving, and the opponent.
  function table(game) {
    // A board asks for the legal moves and the status on every draw: each position works them out once.
    let legal = null;
    let known = null;
    const moved = () => (legal = known = null);
    game.legal = () => (legal ??= game.moves());
    const api = {
      get board() {
        return copy(game.board);
      },
      get turn() {
        return game.turn;
      },
      get last() {
        return clone(game.history.at(-1)?.move);
      },
      get history() {
        return game.history.map((h) => clone(h.move));
      },
      moves: (from) => clone(square(from) ? game.legal().filter((m) => m.from && same(m.from, from)) : game.legal()),
      play(given, to, promo) {
        const want = square(given) ? { from: given, to, promo } : given ?? {};
        if (!(want.pass || square(want.to)) || (want.from !== undefined && !square(want.from)) || game.drawn?.()) return false;
        const found = game
          .legal()
          .find(
            (m) =>
              (want.pass ? m.pass : !m.pass && same(m.to, want.to)) &&
              (!m.from || (want.from && same(m.from, want.from))) &&
              (m.drop ?? null) === (want.drop ?? null) &&
              (!want.path || stringifyJSON(m.path) === stringifyJSON(want.path)) &&
              (m.promo === undefined || m.promo === (want.promo ?? m.promo)),
          );
        if (!found) return false;
        game.make(found);
        moved();
        return true;
      },
      undo(count = 1) {
        for (let i = 0; i < count && game.history.length; i++) game.unmake();
        moved();
      },
      // Its text is in the user's language, which can change between moves.
      status() {
        if (known?.locale !== locale()) known = { locale: locale(), value: game.status() };
        return clone(known.value);
      },
      ai(ms = 30) {
        return game.drawn?.() ? null : clone(search(game, ms, game.depth));
      },
      save: () => ({ game: game.name, moves: game.history.map((h) => clone(h.move)) }),
      view: (options = {}) => game.view(api, options),
    };
    return api;
  }
  // A save replays without the full legality check, which would not fit one call's budget.
  function restore(game, saved, api) {
    const moves = saved && saved.game === game.name && Array.isArray(saved.moves) ? saved.moves : [];
    for (const want of moves) {
      if (!want || !(want.pass || square(want.to)) || (want.from !== undefined && !square(want.from))) break;
      const found = game.quick(want);
      if (!found) break;
      game.make(found);
    }
    return api;
  }

  // A tap on a square, while the game is on and it is the player's turn.
  function tapper(api, options, act) {
    return (at) => {
      if (!at || api.status().over || (options.you && api.turn !== options.you)) return;
      act(at);
    };
  }

  // ---- the look every board shares ----
  // Theme colours with an opacity follow light and dark; pieces keep their own fixed tones.
  const TONES = { light: "#fbfaf7", dark: "#2a2933", ivory: "#f6efe2", red: "#ef4765", yellow: "#f2b705" };
  const INKS = { light: "#2a2933", dark: "#fbfaf7", ivory: "#2a2933", red: "#ffffff", yellow: "#2a2933" };
  const RED_INK = "#c8372d";
  function piece(out, x, y, cell, p) {
    const r = cell * (Number.isFinite(p.scale) ? p.scale : 0.42);
    const tone = TONES[p.tone] ?? p.tone ?? TONES.light;
    if (p.shape === "x") {
      const d = r * 0.62;
      const ink = { stroke: p.tone ?? "accent", width: cell * 0.1 };
      out.push({ line: [[x - d, y - d], [x + d, y + d]], ...ink }, { line: [[x - d, y + d], [x + d, y - d]], ...ink });
      return;
    }
    if (p.shape === "o") {
      out.push({ circle: [x, y, r * 0.68], stroke: p.tone ?? "text", width: cell * 0.1 });
      return;
    }
    const deep = p.tone === "dark" || p.tone === "red";
    const s = p.down ? -1 : 1;
    const edge = { stroke: deep ? "#ffffff26" : "#00000029", width: 1 };
    if (p.shape === "pentagon") {
      // A shogi piece points at the side it faces.
      const [w, h] = [r * 1.9, r * 2.15];
      const at = (dy) => [[0, -0.5], [0.36, -0.3], [0.44, 0.5], [-0.44, 0.5], [-0.36, -0.3]].map(([a, b]) => [x + a * w, y + s * b * h + dy]);
      out.push({ polygon: at(r * 0.1), fill: "#000000", opacity: 0.16 }, { polygon: at(0), fill: tone, ...edge });
    } else {
      out.push({ circle: [x, y + r * 0.1, r], fill: "#000000", opacity: 0.18 }, { circle: [x, y, r], fill: tone, ...edge });
      if (p.ring) out.push({ circle: [x, y, r * 0.8], stroke: p.ring, width: 1, opacity: 0.55 });
    }
    if (p.label !== undefined && p.label !== null)
      out.push({ label: [x, y + (p.shape === "pentagon" ? s * r * 0.12 : 0), String(p.label)], fill: p.ink ?? INKS[p.tone] ?? INKS.light, size: Number.isFinite(p.font) ? p.font : r * 1.2 });
  }
  const starPoints = (n) => {
    if (n < 9) return [];
    const [a, b, m] = [n >= 13 ? 3 : 2, n - (n >= 13 ? 4 : 3), (n - 1) / 2];
    const out = [[a, a], [a, b], [b, a], [b, b]];
    if (n % 2) out.push([m, m]);
    if (n >= 19 && n % 2) out.push([a, m], [m, a], [m, b], [b, m]);
    return out;
  };
  // ---- chess ----
  const CHESS_START = ["rnbqkbnr", "pppppppp", "........", "........", "........", "........", "PPPPPPPP", "RNBQKBNR"];
  const CHESS_VALUE = { p: 100, n: 320, b: 330, r: 500, q: 900, k: 0 };
  const GLYPH = { k: "♔", q: "♕", r: "♖", b: "♗", n: "♘", p: "♙" };
  const KNIGHT = [[-2, -1], [-2, 1], [-1, -2], [-1, 2], [1, -2], [1, 2], [2, -1], [2, 1]];
  const KING = [[-1, -1], [-1, 0], [-1, 1], [0, -1], [0, 1], [1, -1], [1, 0], [1, 1]];
  const ROOK = [[-1, 0], [1, 0], [0, -1], [0, 1]];
  const BISHOP = [[-1, -1], [-1, 1], [1, -1], [1, 1]];
  g.chess = (saved) => {
    const ok = inside(8, 8);
    const side = (p) => (p ? (p === p.toUpperCase() ? "w" : "b") : null);
    const game = {
      name: "chess",
      depth: 4,
      board: CHESS_START.map((row) => [...row].map((ch) => (ch === "." ? null : ch))),
      turn: "w",
      castle: { K: true, Q: true, k: true, q: true },
      ep: null,
      half: 0,
      history: [],
    };
    const attacked = (r, c, by) => {
      const own = (p, kind) => p && side(p) === by && p.toLowerCase() === kind;
      const pawn = by === "w" ? 1 : -1;
      for (const dc of [-1, 1]) if (ok(r + pawn, c + dc) && own(game.board[r + pawn][c + dc], "p")) return true;
      for (const [dr, dc] of KNIGHT) if (ok(r + dr, c + dc) && own(game.board[r + dr][c + dc], "n")) return true;
      for (const [dr, dc] of KING) if (ok(r + dr, c + dc) && own(game.board[r + dr][c + dc], "k")) return true;
      for (const [dirs, kinds] of [[ROOK, "rq"], [BISHOP, "bq"]])
        for (const [dr, dc] of dirs)
          for (let y = r + dr, x = c + dc; ok(y, x); y += dr, x += dc) {
            const p = game.board[y][x];
            if (!p) continue;
            if (side(p) === by && kinds.includes(p.toLowerCase())) return true;
            break;
          }
      return false;
    };
    const king = (who) => {
      for (let r = 0; r < 8; r++) for (let c = 0; c < 8; c++) if (game.board[r][c] === (who === "w" ? "K" : "k")) return [r, c];
      return null;
    };
    const inCheck = (who) => {
      const at = king(who);
      return at ? attacked(at[0], at[1], who === "w" ? "b" : "w") : false;
    };
    const pseudo = () => {
      const out = [];
      const me = game.turn;
      const foe = me === "w" ? "b" : "w";
      for (let r = 0; r < 8; r++)
        for (let c = 0; c < 8; c++) {
          const p = game.board[r][c];
          if (!p || side(p) !== me) continue;
          const kind = p.toLowerCase();
          const add = (y, x, extra) => out.push({ from: [r, c], to: [y, x], ...extra });
          if (kind === "p") {
            const dir = me === "w" ? -1 : 1;
            const last = me === "w" ? 0 : 7;
            const push = (y, x) => (y === last ? ["q", "r", "b", "n"].forEach((promo) => add(y, x, { promo })) : add(y, x));
            if (ok(r + dir, c) && !game.board[r + dir][c]) {
              push(r + dir, c);
              if (r === (me === "w" ? 6 : 1) && !game.board[r + 2 * dir][c]) add(r + 2 * dir, c);
            }
            for (const dc of [-1, 1]) {
              const y = r + dir;
              const x = c + dc;
              if (!ok(y, x)) continue;
              if (side(game.board[y][x]) === foe) push(y, x);
              else if (game.ep && same(game.ep, [y, x])) add(y, x, { ep: true });
            }
            continue;
          }
          const steps = kind === "n" ? KNIGHT : kind === "k" ? KING : kind === "r" ? ROOK : kind === "b" ? BISHOP : KING;
          const slides = kind === "r" || kind === "b" || kind === "q";
          for (const [dr, dc] of steps)
            for (let y = r + dr, x = c + dc; ok(y, x); y += dr, x += dc) {
              const q = game.board[y][x];
              if (side(q) === me) break;
              add(y, x);
              if (q || !slides) break;
            }
          if (kind === "k") {
            const home = me === "w" ? 7 : 0;
            const rights = me === "w" ? ["K", "Q"] : ["k", "q"];
            if (r === home && c === 4 && !attacked(home, 4, foe)) {
              const rook = me === "w" ? "R" : "r";
              if (game.castle[rights[0]] && game.board[home][7] === rook && !game.board[home][5] && !game.board[home][6] && !attacked(home, 5, foe))
                add(home, 6, { castle: "k" });
              if (game.castle[rights[1]] && game.board[home][0] === rook && !game.board[home][1] && !game.board[home][2] && !game.board[home][3] && !attacked(home, 3, foe))
                add(home, 2, { castle: "q" });
            }
          }
        }
      return out;
    };
    game.make = (m) => {
      const b = game.board;
      const [fr, fc] = m.from;
      const [tr, tc] = m.to;
      const piece = b[fr][fc];
      const undo = { move: m, captured: b[tr][tc], castle: { ...game.castle }, ep: game.ep, half: game.half };
      if (m.ep) {
        undo.captured = b[fr][tc];
        b[fr][tc] = null;
      }
      b[tr][tc] = m.promo ? (game.turn === "w" ? m.promo.toUpperCase() : m.promo) : piece;
      b[fr][fc] = null;
      if (m.castle) {
        const [from, to] = m.castle === "k" ? [7, 5] : [0, 3];
        b[tr][to] = b[tr][from];
        b[tr][from] = null;
      }
      for (const [r, c, right] of [[7, 4, "KQ"], [0, 4, "kq"], [7, 0, "Q"], [7, 7, "K"], [0, 0, "q"], [0, 7, "k"]])
        if ((fr === r && fc === c) || (tr === r && tc === c)) for (const x of right) game.castle[x] = false;
      game.ep = piece.toLowerCase() === "p" && Math.abs(tr - fr) === 2 ? [(fr + tr) / 2, fc] : null;
      game.half = piece.toLowerCase() === "p" || undo.captured ? 0 : game.half + 1;
      game.turn = game.turn === "w" ? "b" : "w";
      game.history.push(undo);
    };
    game.unmake = () => {
      const undo = game.history.pop();
      if (!undo) return;
      const m = undo.move;
      const b = game.board;
      const [fr, fc] = m.from;
      const [tr, tc] = m.to;
      game.turn = game.turn === "w" ? "b" : "w";
      b[fr][fc] = m.promo ? (game.turn === "w" ? "P" : "p") : b[tr][tc];
      b[tr][tc] = m.ep ? null : undo.captured;
      if (m.ep) b[fr][tc] = undo.captured;
      if (m.castle) {
        const [from, to] = m.castle === "k" ? [7, 5] : [0, 3];
        b[tr][from] = b[tr][to];
        b[tr][to] = null;
      }
      game.castle = undo.castle;
      game.ep = undo.ep;
      game.half = undo.half;
    };
    game.moves = () => {
      const me = game.turn;
      return pseudo().filter((m) => {
        game.make(m);
        const safe = !inCheck(me);
        game.unmake();
        return safe;
      });
    };
    game.quick = (want) =>
      want.from && pseudo().find((m) => same(m.from, want.from) && same(m.to, want.to) && (!m.promo || m.promo === (want.promo ?? "q")));
    game.gain = (m) => (m.promo ? 800 : 0) + (game.board[m.to[0]][m.to[1]] ? 10 * CHESS_VALUE[game.board[m.to[0]][m.to[1]].toLowerCase()] - CHESS_VALUE[game.board[m.from[0]][m.from[1]].toLowerCase()] : 0);
    game.dead = (ply) => (inCheck(game.turn) ? -100000 + ply : 0);
    game.score = () => {
      let s = 0;
      for (let r = 0; r < 8; r++)
        for (let c = 0; c < 8; c++) {
          const p = game.board[r][c];
          if (!p) continue;
          const kind = p.toLowerCase();
          const white = side(p) === "w";
          let v = CHESS_VALUE[kind];
          if (kind === "n" || kind === "b") v += 12 - 3 * (Math.abs(3.5 - r) + Math.abs(3.5 - c));
          if (kind === "p") v += 6 * (white ? 6 - r : r - 1) + (c >= 2 && c <= 5 ? 6 : 0);
          s += white ? v : -v;
        }
      return game.turn === "w" ? s : -s;
    };
    const pieces = () => game.board.flat().filter(Boolean).map((p) => p.toLowerCase());
    // Fifty quiet moves, or too little left to mate with.
    game.drawn = () => game.half >= 100 || (pieces().length <= 3 && pieces().every((p) => p === "k" || p === "n" || p === "b"));
    game.status = () => {
      const check = inCheck(game.turn);
      const turn = game.turn;
      const who = (s) => (s === "w" ? say("white") : say("black"));
      if (!game.legal().length)
        return check
          ? { over: true, winner: turn === "w" ? "b" : "w", reason: "checkmate", check, text: say("mate", who(turn === "w" ? "b" : "w")) }
          : { over: true, winner: null, reason: "stalemate", check, text: say("stalemate") };
      if (game.half >= 100) return { over: true, winner: null, reason: "fifty", check, text: say("fifty") };
      if (game.drawn())
        return { over: true, winner: null, reason: "material", check, text: say("material") };
      return { over: false, winner: null, reason: null, check, text: check ? say("check", who(turn)) : say("turn", who(turn)) };
    };
    game.view = (api, options) => {
      const pieces = [];
      for (let r = 0; r < 8; r++)
        for (let c = 0; c < 8; c++) {
          const p = game.board[r][c];
          if (p) pieces.push({ at: [r, c], tone: side(p) === "w" ? "light" : "dark", label: GLYPH[p.toLowerCase()], font: 22, scale: 0.4 });
        }
      const last = api.last;
      const press = tapper(api, options, (at) => {
        const p = game.board[at[0]][at[1]];
        if (selected && api.moves(selected).some((m) => same(m.to, at))) {
          const from = selected;
          selected = null;
          api.play(from, at, options.promo ?? "q");
          options.move?.(api.last);
          return;
        }
        selected = p && side(p) === game.turn ? at : null;
      });
      return g.board({
        rows: 8,
        cols: 8,
        grid: "checker",
        flip: options.flip ?? options.you === "b",
        pieces,
        pick: selected,
        last: last ? [last.from, last.to] : [],
        hints: selected ? api.moves(selected).map((m) => m.to) : [],
        alert: api.status().check ? king(game.turn) : null,
        press,
      });
    };
    let selected = null;
    return restore(game, saved, table(game));
  };

  // ---- xiangqi ----
  const XQ_START = ["rnbakabnr", ".........", ".c.....c.", "p.p.p.p.p", ".........", ".........", "P.P.P.P.P", ".C.....C.", ".........", "RNBAKABNR"];
  const XQ_VALUE = { k: 0, a: 200, b: 200, n: 400, r: 900, c: 450, p: 100 };
  const XQ_NAME = { K: "帅", A: "仕", B: "相", N: "马", R: "车", C: "炮", P: "兵", k: "将", a: "士", b: "象", n: "马", r: "车", c: "炮", p: "卒" };
  g.xiangqi = (saved) => {
    const ok = inside(10, 9);
    const side = (p) => (p ? (p === p.toUpperCase() ? "r" : "b") : null);
    const game = {
      name: "xiangqi",
      depth: 3,
      board: XQ_START.map((row) => [...row].map((ch) => (ch === "." ? null : ch))),
      turn: "r",
      history: [],
    };
    const palace = (who, r, c) => c >= 3 && c <= 5 && (who === "r" ? r >= 7 : r <= 2);
    const ownHalf = (who, r) => (who === "r" ? r >= 5 : r <= 4);
    const targets = (r, c, who) => {
      const b = game.board;
      const p = b[r][c];
      const out = [];
      const add = (y, x) => {
        if (ok(y, x) && side(b[y][x]) !== who) out.push([y, x]);
      };
      switch (p.toLowerCase()) {
        case "k":
          for (const [dr, dc] of ROOK) if (palace(who, r + dr, c + dc)) add(r + dr, c + dc);
          break;
        case "a":
          for (const [dr, dc] of BISHOP) if (palace(who, r + dr, c + dc)) add(r + dr, c + dc);
          break;
        case "b":
          for (const [dr, dc] of BISHOP)
            if (ok(r + 2 * dr, c + 2 * dc) && ownHalf(who, r + 2 * dr) && !b[r + dr][c + dc]) add(r + 2 * dr, c + 2 * dc);
          break;
        case "n":
          for (const [dr, dc] of ROOK) {
            if (!ok(r + dr, c + dc) || b[r + dr][c + dc]) continue;
            for (const s of [-1, 1]) dr ? add(r + 2 * dr, c + s) : add(r + s, c + 2 * dc);
          }
          break;
        case "r":
        case "c":
          for (const [dr, dc] of ROOK) {
            let screen = false;
            for (let y = r + dr, x = c + dc; ok(y, x); y += dr, x += dc) {
              const q = b[y][x];
              if (p.toLowerCase() === "r") {
                add(y, x);
                if (q) break;
              } else if (!screen) {
                if (q) screen = true;
                else add(y, x);
              } else if (q) {
                if (side(q) !== who) out.push([y, x]);
                break;
              }
            }
          }
          break;
        case "p": {
          const dir = who === "r" ? -1 : 1;
          add(r + dir, c);
          if (!ownHalf(who, r)) {
            add(r, c - 1);
            add(r, c + 1);
          }
          break;
        }
      }
      return out;
    };
    const king = (who) => {
      for (let r = 0; r < 10; r++) for (let c = 3; c <= 5; c++) if (game.board[r][c] === (who === "r" ? "K" : "k")) return [r, c];
      return null;
    };
    // Looks out from the general: chariots and the facing general on its lines, cannons past
    // one screen, horses with a free leg, and soldiers in front or beside.
    const inCheck = (who) => {
      const at = king(who);
      if (!at) return true;
      const [r, c] = at;
      const b = game.board;
      const foe = who === "r" ? "b" : "r";
      const is = (y, x, kind) => ok(y, x) && side(b[y][x]) === foe && b[y][x].toLowerCase() === kind;
      for (const [dr, dc] of ROOK) {
        let seen = 0;
        for (let y = r + dr, x = c + dc; ok(y, x); y += dr, x += dc) {
          const p = b[y][x];
          if (!p) continue;
          seen++;
          if (seen === 1 && side(p) === foe && (p.toLowerCase() === "r" || (dc === 0 && p.toLowerCase() === "k"))) return true;
          if (seen === 2) {
            if (side(p) === foe && p.toLowerCase() === "c") return true;
            break;
          }
        }
      }
      for (const [dr, dc] of KNIGHT)
        if (is(r + dr, c + dc, "n")) {
          // The horse steps first along the long side of its move, from its own square.
          const leg = Math.abs(dr) === 2 ? [r + dr / 2, c + dc] : [r + dr, c + dc / 2];
          if (!b[leg[0]][leg[1]]) return true;
        }
      const ahead = foe === "r" ? 1 : -1;
      return is(r + ahead, c, "p") || is(r, c - 1, "p") || is(r, c + 1, "p");
    };
    game.make = (m) => {
      const b = game.board;
      game.history.push({ move: m, captured: b[m.to[0]][m.to[1]] });
      b[m.to[0]][m.to[1]] = b[m.from[0]][m.from[1]];
      b[m.from[0]][m.from[1]] = null;
      game.turn = game.turn === "r" ? "b" : "r";
    };
    game.unmake = () => {
      const undo = game.history.pop();
      if (!undo) return;
      const b = game.board;
      const m = undo.move;
      b[m.from[0]][m.from[1]] = b[m.to[0]][m.to[1]];
      b[m.to[0]][m.to[1]] = undo.captured;
      game.turn = game.turn === "r" ? "b" : "r";
    };
    game.moves = () => {
      const me = game.turn;
      const out = [];
      for (let r = 0; r < 10; r++)
        for (let c = 0; c < 9; c++)
          if (side(game.board[r][c]) === me)
            for (const to of targets(r, c, me)) {
              const m = { from: [r, c], to };
              game.make(m);
              if (!inCheck(me)) out.push(m);
              game.unmake();
            }
      return out;
    };
    game.quick = (want) =>
      want.from && side(game.board[want.from[0]][want.from[1]]) === game.turn && targets(want.from[0], want.from[1], game.turn).some((t) => same(t, want.to))
        ? { from: want.from, to: want.to }
        : null;
    game.gain = (m) => {
      const q = game.board[m.to[0]][m.to[1]];
      return q ? 10 * (q.toLowerCase() === "k" ? 10000 : XQ_VALUE[q.toLowerCase()]) - XQ_VALUE[game.board[m.from[0]][m.from[1]].toLowerCase()] : 0;
    };
    game.dead = (ply) => -100000 + ply;
    game.score = () => {
      let s = 0;
      for (let r = 0; r < 10; r++)
        for (let c = 0; c < 9; c++) {
          const p = game.board[r][c];
          if (!p) continue;
          const who = side(p);
          let v = XQ_VALUE[p.toLowerCase()];
          if (p.toLowerCase() === "p" && !ownHalf(who, r)) v += 100 - 10 * Math.abs(4 - c);
          if (p.toLowerCase() === "n") v += 20 - 5 * Math.abs(4 - c);
          s += who === "r" ? v : -v;
        }
      return game.turn === "r" ? s : -s;
    };
    game.status = () => {
      const turn = game.turn;
      const check = inCheck(turn);
      const who = (s) => (s === "r" ? say("red") : say("black"));
      const foe = turn === "r" ? "b" : "r";
      if (!game.legal().length)
        return { over: true, winner: foe, reason: check ? "checkmate" : "stalemate", check, text: check ? say("shogiMate", who(foe)) : say("noMoves", who(foe)) };
      return { over: false, winner: null, reason: null, check, text: check ? say("shogiCheck", who(turn)) : say("turn", who(turn)) };
    };
    game.view = (api, options) => {
      const flip = options.flip ?? options.you === "b";
      const S = 40;
      // The lines are the same either way up; only the river's words swap.
      const at = (r, c) => [c * S + S / 2, r * S + S / 2];
      const ink = { stroke: "muted", opacity: 0.75, width: 1 };
      const under = [];
      for (let r = 0; r < 10; r++) under.push({ line: [at(r, 0), at(r, 8)], ...ink });
      for (let c = 0; c < 9; c++)
        if (c === 0 || c === 8) under.push({ line: [at(0, c), at(9, c)], ...ink });
        else under.push({ line: [at(0, c), at(4, c)], ...ink }, { line: [at(5, c), at(9, c)], ...ink });
      for (const [a, b] of [[[0, 3], [2, 5]], [[0, 5], [2, 3]], [[7, 3], [9, 5]], [[7, 5], [9, 3]]]) under.push({ line: [at(...a), at(...b)], ...ink });
      const ry = 4.5 * S + S / 2;
      under.push({ label: [2.5 * S, ry, flip ? "汉 界" : "楚 河"], fill: "muted", size: 18 }, { label: [6.5 * S, ry, flip ? "楚 河" : "汉 界"], fill: "muted", size: 18 });
      const pieces = [];
      for (let r = 0; r < 10; r++)
        for (let c = 0; c < 9; c++) {
          const p = game.board[r][c];
          if (!p) continue;
          const ink = side(p) === "r" ? RED_INK : INKS.light;
          pieces.push({ at: [r, c], tone: "ivory", label: XQ_NAME[p], ink, ring: ink, font: 20, scale: 0.43 });
        }
      const last = api.last;
      const press = tapper(api, options, (spot) => {
        const p = game.board[spot[0]][spot[1]];
        if (selected && api.moves(selected).some((m) => same(m.to, spot))) {
          const from = selected;
          selected = null;
          api.play(from, spot);
          options.move?.(api.last);
          return;
        }
        selected = p && side(p) === game.turn ? spot : null;
      });
      return g.board({
        rows: 10,
        cols: 9,
        cell: S,
        grid: "none",
        flip,
        under,
        pieces,
        pick: selected,
        last: last ? [last.from, last.to] : [],
        hints: selected ? api.moves(selected).map((m) => m.to) : [],
        alert: api.status().check ? king(game.turn) : null,
        press,
      });
    };
    let selected = null;
    return restore(game, saved, table(game));
  };

  // ---- gomoku ----
  g.gomoku = (size = 15, saved) => {
    if (typeof size === "object" && size !== null) [size, saved] = [size.size ?? 15, size];
    const n = Math.max(5, Math.min(19, Math.floor(Number(size) || 15)));
    const ok = inside(n, n);
    const game = {
      name: "gomoku",
      board: Array.from({ length: n }, () => Array(n).fill(null)),
      turn: "b",
      history: [],
      won: null,
    };
    const DIRS = [[0, 1], [1, 0], [1, 1], [1, -1]];
    const run = (r, c, who, dr, dc) => {
      let k = 0;
      for (let y = r + dr, x = c + dc; ok(y, x) && game.board[y][x] === who; y += dr, x += dc) k++;
      const end = [r + dr * (k + 1), c + dc * (k + 1)];
      return [k, ok(...end) && !game.board[end[0]][end[1]]];
    };
    const five = (r, c, who) => DIRS.some(([dr, dc]) => 1 + run(r, c, who, dr, dc)[0] + run(r, c, who, -dr, -dc)[0] >= 5);
    game.make = (m) => {
      const [r, c] = m.to;
      game.board[r][c] = game.turn;
      game.history.push({ move: m, won: game.won });
      if (five(r, c, game.turn)) game.won = game.turn;
      game.turn = game.turn === "b" ? "w" : "b";
    };
    game.unmake = () => {
      const undo = game.history.pop();
      if (!undo) return;
      game.board[undo.move.to[0]][undo.move.to[1]] = null;
      game.won = undo.won;
      game.turn = game.turn === "b" ? "w" : "b";
    };
    game.quick = (want) => (!game.won && ok(...want.to) && !game.board[want.to[0]][want.to[1]] ? { to: want.to } : null);
    game.moves = () => {
      if (game.won) return [];
      const out = [];
      for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (!game.board[r][c]) out.push({ to: [r, c] });
      return out;
    };
    const value = (r, c, who) => {
      let total = 0;
      for (const [dr, dc] of DIRS) {
        const [a, openA] = run(r, c, who, dr, dc);
        const [b, openB] = run(r, c, who, -dr, -dc);
        const len = 1 + a + b;
        const open = (openA ? 1 : 0) + (openB ? 1 : 0);
        if (len >= 5) total += 1e7;
        else if (open === 0) continue;
        else total += [0, 10, 100, 1000, 100000][len] * (open === 2 ? 10 : 1);
      }
      return total;
    };
    game.status = () => {
      const who = (s) => (s === "b" ? say("black") : say("white"));
      if (game.won) return { over: true, winner: game.won, reason: "five", check: false, text: say("five", who(game.won)) };
      if (game.history.length === n * n) return { over: true, winner: null, reason: "full", check: false, text: say("full") };
      return { over: false, winner: null, reason: null, check: false, text: say("turn", who(game.turn)) };
    };
    const ai = () => {
      if (game.won) return null;
      if (!game.history.length) return { to: [n >> 1, n >> 1] };
      const me = game.turn;
      const foe = me === "b" ? "w" : "b";
      let best = null;
      let top = -1;
      for (let r = 0; r < n; r++)
        for (let c = 0; c < n; c++) {
          if (game.board[r][c]) continue;
          let near = false;
          for (let y = r - 2; y <= r + 2 && !near; y++) for (let x = c - 2; x <= c + 2; x++) if (ok(y, x) && game.board[y][x]) near = true;
          if (!near) continue;
          const v = value(r, c, me) * 1.1 + value(r, c, foe) - Math.abs(r - (n >> 1)) - Math.abs(c - (n >> 1));
          if (v > top) [top, best] = [v, { to: [r, c] }];
        }
      return best ?? game.moves()[0] ?? null;
    };
    game.view = (api, options) => {
      const pieces = [];
      for (let r = 0; r < n; r++)
        for (let c = 0; c < n; c++) if (game.board[r][c]) pieces.push({ at: [r, c], tone: game.board[r][c] === "b" ? "dark" : "light", scale: 0.45 });
      const last = api.last;
      const press = tapper(api, options, (spot) => {
        if (api.play({ to: spot })) options.move?.(api.last);
      });
      return g.board({ rows: n, cols: n, cell: 24, grid: "points", stars: starPoints(n), pieces, last: last ? [last.to] : [], press });
    };
    const api = table(game);
    api.ai = () => (api.status().over ? null : clone(ai()));
    api.save = () => ({ game: "gomoku", size: n, moves: game.history.map((h) => clone(h.move)) });
    return restore(game, saved, api);
  };

  // Black and white, for the games that only have stones.
  const stoneSide = (s) => (s === "b" ? say("black") : say("white"));
  const other = (s, a, b) => (s === a ? b : a);
  const ongoing = (turn, who, note) => ({ over: false, winner: null, reason: null, check: false, text: note ?? say("turn", who(turn)) });

  // ---- go ----
  // Captures, no suicide, simple ko, pass; two passes in a row end it, scored by area with komi.
  // Known limit: dead stones are not taken off at the end; play them out before passing.
  g.go = (size = 9, saved) => {
    if (typeof size === "object" && size !== null) [size, saved] = [size.size ?? 9, size];
    const n = Math.max(5, Math.min(19, Math.floor(Number(size) || 9)));
    const ok = inside(n, n);
    const game = { name: "go", board: Array.from({ length: n }, () => Array(n).fill(null)), turn: "b", history: [], passes: 0, komi: 7.5 };
    const b = game.board;
    const group = (r, c) => {
      const who = b[r][c];
      const stones = [];
      const seen = new Set([r * n + c]);
      const free = new Set();
      const todo = [[r, c]];
      while (todo.length) {
        const [y, x] = todo.pop();
        stones.push([y, x]);
        for (const [dr, dc] of ROOK) {
          const [yy, xx] = [y + dr, x + dc];
          if (!ok(yy, xx)) continue;
          const k = yy * n + xx;
          if (!b[yy][xx]) free.add(k);
          else if (b[yy][xx] === who && !seen.has(k)) seen.add(k), todo.push([yy, xx]);
        }
      }
      return { stones, libs: free.size };
    };
    const key = () => b.map((row) => row.map((v) => v ?? ".").join("")).join("");
    game.make = (m) => {
      const me = game.turn;
      const undo = { move: m, passes: game.passes, taken: [], before: null };
      if (m.pass) game.passes++;
      else {
        undo.before = key();
        const [r, c] = m.to;
        b[r][c] = me;
        for (const [dr, dc] of ROOK) {
          const [y, x] = [r + dr, c + dc];
          if (ok(y, x) && b[y][x] === other(me, "b", "w") && !group(y, x).libs)
            for (const [sy, sx] of group(y, x).stones) (b[sy][sx] = null), undo.taken.push([sy, sx]);
        }
        game.passes = 0;
      }
      game.turn = other(me, "b", "w");
      game.history.push(undo);
    };
    game.unmake = () => {
      const undo = game.history.pop();
      if (!undo) return;
      game.turn = other(game.turn, "b", "w");
      game.passes = undo.passes;
      if (undo.move.pass) return;
      b[undo.move.to[0]][undo.move.to[1]] = null;
      for (const [y, x] of undo.taken) b[y][x] = other(game.turn, "b", "w");
    };
    // Suicide is out; so is taking one stone back straight after it took one (ko).
    const fine = (r, c) => {
      if (b[r][c]) return false;
      game.make({ to: [r, c] });
      const undo = game.history.at(-1);
      const prior = game.history.at(-2);
      const bad = !group(r, c).libs || (undo.taken.length === 1 && prior?.taken.length === 1 && prior.before === key());
      game.unmake();
      return !bad;
    };
    game.moves = () => {
      if (game.passes >= 2) return [];
      const out = [];
      for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (fine(r, c)) out.push({ to: [r, c] });
      out.push({ pass: true });
      return out;
    };
    game.quick = (want) => (want.pass ? { pass: true } : ok(...want.to) && !b[want.to[0]][want.to[1]] ? { to: want.to } : null);
    // Area: stones on the board plus empty regions only one colour touches.
    const area = () => {
      const total = { b: 0, w: 0 };
      const seen = new Set();
      for (let r = 0; r < n; r++)
        for (let c = 0; c < n; c++) {
          if (b[r][c]) total[b[r][c]]++;
          if (b[r][c] || seen.has(r * n + c)) continue;
          const touch = new Set();
          let size = 0;
          const todo = [[r, c]];
          seen.add(r * n + c);
          while (todo.length) {
            const [y, x] = todo.pop();
            size++;
            for (const [dr, dc] of ROOK) {
              const [yy, xx] = [y + dr, x + dc];
              if (!ok(yy, xx)) continue;
              if (b[yy][xx]) touch.add(b[yy][xx]);
              else if (!seen.has(yy * n + xx)) seen.add(yy * n + xx), todo.push([yy, xx]);
            }
          }
          if (touch.size === 1) total[[...touch][0]] += size;
        }
      total.w += game.komi;
      return total;
    };
    game.status = () => {
      if (game.passes >= 2) {
        const t = area();
        const winner = t.b > t.w ? "b" : "w";
        const score = `${t.b} : ${t.w}`;
        return { over: true, winner, reason: "score", check: false, score: t, text: say("winScore", stoneSide(winner), score) };
      }
      const turn = game.turn;
      const passed = game.history.at(-1)?.move.pass;
      return ongoing(turn, stoneSide, passed ? say("passed", stoneSide(other(turn, "b", "w")), stoneSide(turn)) : undefined);
    };
    // One look ahead: take, save, threaten; never fill its own eye; pass when nothing is worth it.
    const ai = () => {
      if (game.passes >= 2) return null;
      const me = game.turn;
      const mid = (n - 1) / 2;
      const eye = (r, c) => ROOK.every(([dr, dc]) => !ok(r + dr, c + dc) || b[r + dr][c + dc] === me);
      let best = { pass: true };
      let top = game.history.at(-1)?.move.pass ? 0 : -8;
      for (const m of game.legal()) {
        if (m.pass) continue;
        const [r, c] = m.to;
        if (eye(r, c)) continue;
        let saved = 0;
        for (const [dr, dc] of ROOK) if (ok(r + dr, c + dc) && b[r + dr][c + dc] === me && group(r + dr, c + dc).libs === 1) saved += group(r + dr, c + dc).stones.length;
        game.make(m);
        const taken = game.history.at(-1).taken.length;
        const libs = group(r, c).libs;
        let threat = 0;
        for (const [dr, dc] of ROOK) if (ok(r + dr, c + dc) && b[r + dr][c + dc] === other(me, "b", "w") && group(r + dr, c + dc).libs === 1) threat += group(r + dr, c + dc).stones.length;
        game.unmake();
        const edge = Math.min(r, c, n - 1 - r, n - 1 - c);
        const v = 40 * taken + (libs > 1 ? 25 * saved + 10 * threat : -30) + 2 * libs + (edge === 0 ? -6 : edge === 1 ? -2 : 1) - 0.1 * (Math.abs(r - mid) + Math.abs(c - mid));
        if (v > top) [top, best] = [v, m];
      }
      return best;
    };
    game.view = (api, options) => {
      const pieces = [];
      for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (b[r][c]) pieces.push({ at: [r, c], tone: b[r][c] === "b" ? "dark" : "light", scale: 0.47 });
      const last = api.last;
      const yours = !api.status().over && (!options.you || api.turn === options.you);
      const press = tapper(api, options, (spot) => {
        if (api.play({ to: spot })) options.move?.(api.last);
      });
      const board = g.board({ rows: n, cols: n, cell: Math.floor(324 / n), grid: "points", stars: starPoints(n), pieces, last: last?.to ? [last.to] : [], press });
      return g.stack(
        board,
        yours ? g.button(say("pass"), () => {
          if (api.play({ pass: true })) options.move?.(api.last);
        }) : null,
      );
    };
    const api = table(game);
    api.ai = () => (api.status().over ? null : clone(ai()));
    api.save = () => ({ game: "go", size: n, moves: game.history.map((h) => clone(h.move)) });
    return restore(game, saved, api);
  };

  // ---- reversi ----
  const CORNER = [
    [100, -20, 10, 5, 5, 10, -20, 100],
    [-20, -50, -2, -2, -2, -2, -50, -20],
    [10, -2, 1, 1, 1, 1, -2, 10],
    [5, -2, 1, 0, 0, 1, -2, 5],
  ];
  const WEIGHT = [...CORNER, ...CORNER.slice().reverse()];
  g.reversi = (saved) => {
    const ok = inside(8, 8);
    const game = { name: "reversi", depth: 6, board: Array.from({ length: 8 }, () => Array(8).fill(null)), turn: "b", history: [] };
    const b = game.board;
    [b[3][3], b[3][4], b[4][3], b[4][4]] = ["w", "b", "b", "w"];
    const flips = (r, c, who) => {
      if (b[r][c]) return [];
      const out = [];
      for (const [dr, dc] of KING) {
        const run = [];
        let [y, x] = [r + dr, c + dc];
        while (ok(y, x) && b[y][x] === other(who, "b", "w")) run.push([y, x]), (y += dr), (x += dc);
        if (run.length && ok(y, x) && b[y][x] === who) out.push(...run);
      }
      return out;
    };
    const raw = (who) => {
      const out = [];
      for (let r = 0; r < 8; r++) for (let c = 0; c < 8; c++) if (flips(r, c, who).length) out.push({ to: [r, c] });
      return out;
    };
    // A side with nowhere to go passes by itself.
    game.make = (m) => {
      const me = game.turn;
      const flipped = flips(m.to[0], m.to[1], me);
      b[m.to[0]][m.to[1]] = me;
      for (const [y, x] of flipped) b[y][x] = me;
      game.turn = other(me, "b", "w");
      const skip = !raw(game.turn).length && raw(me).length > 0;
      if (skip) game.turn = me;
      game.history.push({ move: m, flipped, skip, mover: me });
    };
    game.unmake = () => {
      const undo = game.history.pop();
      if (!undo) return;
      b[undo.move.to[0]][undo.move.to[1]] = null;
      for (const [y, x] of undo.flipped) b[y][x] = other(undo.mover, "b", "w");
      game.turn = undo.mover;
    };
    game.moves = () => raw(game.turn);
    game.quick = (want) => (ok(...want.to) && flips(want.to[0], want.to[1], game.turn).length ? { to: want.to } : null);
    const count = () => {
      const t = { b: 0, w: 0 };
      for (const row of b) for (const v of row) if (v) t[v]++;
      return t;
    };
    game.gain = (m) => WEIGHT[m.to[0]][m.to[1]];
    game.score = () => {
      let s = 0;
      for (let r = 0; r < 8; r++) for (let c = 0; c < 8; c++) if (b[r][c]) s += (b[r][c] === game.turn ? 1 : -1) * (WEIGHT[r][c] + 1);
      return s + 4 * raw(game.turn).length;
    };
    game.dead = () => {
      const t = count();
      const d = t[game.turn] - t[other(game.turn, "b", "w")];
      return d ? Math.sign(d) * 100000 + d : 0;
    };
    game.status = () => {
      const t = count();
      const tally = `${t.b} : ${t.w}`;
      if (!game.legal().length) {
        const winner = t.b === t.w ? null : t.b > t.w ? "b" : "w";
        return { over: true, winner, reason: "count", check: false, score: t, text: winner ? say("winScore", stoneSide(winner), tally) : say("drawScore", tally) };
      }
      const turn = game.turn;
      const skipped = game.history.at(-1)?.skip;
      return {
        ...ongoing(turn, stoneSide),
        score: t,
        text: skipped
          ? say("skipped", stoneSide(other(turn, "b", "w")), stoneSide(turn))
          : say("turnScore", stoneSide(turn), tally),
      };
    };
    game.view = (api, options) => {
      const pieces = [];
      for (let r = 0; r < 8; r++) for (let c = 0; c < 8; c++) if (b[r][c]) pieces.push({ at: [r, c], tone: b[r][c] === "b" ? "dark" : "light", scale: 0.4 });
      const last = api.last;
      const yours = !options.you || api.turn === options.you;
      const press = tapper(api, options, (spot) => {
        if (api.play({ to: spot })) options.move?.(api.last);
      });
      return g.board({ rows: 8, cols: 8, grid: "squares", pieces, last: last ? [last.to] : [], hints: yours ? api.moves().map((m) => m.to) : [], press });
    };
    return restore(game, saved, table(game));
  };

  // ---- tic-tac-toe ----
  const THREES = [[0, 1, 2], [3, 4, 5], [6, 7, 8], [0, 3, 6], [1, 4, 7], [2, 5, 8], [0, 4, 8], [2, 4, 6]];
  g.tictactoe = (saved) => {
    const game = { name: "tictactoe", depth: 9, board: [[null, null, null], [null, null, null], [null, null, null]], turn: "x", history: [], won: null };
    const b = game.board;
    const at = (i) => b[Math.floor(i / 3)][i % 3];
    game.make = (m) => {
      b[m.to[0]][m.to[1]] = game.turn;
      game.history.push({ move: m, won: game.won });
      const line = THREES.find((t) => t.every((i) => at(i) === game.turn));
      if (line) game.won = { side: game.turn, line };
      game.turn = other(game.turn, "x", "o");
    };
    game.unmake = () => {
      const undo = game.history.pop();
      if (!undo) return;
      b[undo.move.to[0]][undo.move.to[1]] = null;
      game.won = undo.won;
      game.turn = other(game.turn, "x", "o");
    };
    game.moves = () => {
      if (game.won) return [];
      const out = [];
      for (const i of [4, 0, 2, 6, 8, 1, 3, 5, 7]) if (!at(i)) out.push({ to: [Math.floor(i / 3), i % 3] });
      return out;
    };
    game.quick = (want) => (!game.won && b[want.to[0]]?.[want.to[1]] === null ? { to: want.to } : null);
    game.gain = () => 0;
    game.score = () => 0;
    game.dead = (ply) => (game.won ? -1000 + ply : 0);
    const mark = (s) => (s === "x" ? "X" : "O");
    game.status = () => {
      if (game.won) {
        const w = mark(game.won.side);
        return { over: true, winner: game.won.side, reason: "three", check: false, text: say("wins", w) };
      }
      if (game.history.length === 9) return { over: true, winner: null, reason: "full", check: false, text: say("draw") };
      return ongoing(game.turn, mark);
    };
    game.view = (api, options) => {
      const pieces = [];
      for (let r = 0; r < 3; r++) for (let c = 0; c < 3; c++) if (b[r][c]) pieces.push({ at: [r, c], shape: b[r][c], tone: b[r][c] === "x" ? "accent" : "text" });
      const S = 80;
      const over = game.won ? [{ line: [game.won.line[0], game.won.line[2]].map((i) => [(i % 3) * S + S / 2, Math.floor(i / 3) * S + S / 2]), stroke: "success", width: 8, opacity: 0.7 }] : [];
      const press = tapper(api, options, (spot) => {
        if (api.play({ to: spot })) options.move?.(api.last);
      });
      return g.board({ rows: 3, cols: 3, cell: S, grid: "lines", pieces, over, press });
    };
    return restore(game, saved, table(game));
  };

  // ---- connect four ----
  g.connect4 = (saved) => {
    const ok = inside(6, 7);
    const game = { name: "connect4", depth: 8, board: Array.from({ length: 6 }, () => Array(7).fill(null)), turn: "r", history: [], won: null };
    const b = game.board;
    const four = (r, c, who) => {
      for (const [dr, dc] of [[0, 1], [1, 0], [1, 1], [1, -1]]) {
        const line = [[r, c]];
        for (const s of [1, -1]) for (let y = r + s * dr, x = c + s * dc; ok(y, x) && b[y][x] === who; y += s * dr, x += s * dc) line.push([y, x]);
        if (line.length >= 4) return line;
      }
      return null;
    };
    game.make = (m) => {
      const [r, c] = m.to;
      b[r][c] = game.turn;
      game.history.push({ move: m, won: game.won });
      const line = four(r, c, game.turn);
      if (line) game.won = { side: game.turn, line };
      game.turn = other(game.turn, "r", "y");
    };
    game.unmake = () => {
      const undo = game.history.pop();
      if (!undo) return;
      b[undo.move.to[0]][undo.move.to[1]] = null;
      game.won = undo.won;
      game.turn = other(game.turn, "r", "y");
    };
    const drop = (c) => {
      for (let r = 5; r >= 0; r--) if (!b[r][c]) return r;
      return -1;
    };
    game.moves = () => {
      if (game.won) return [];
      const out = [];
      for (const c of [3, 2, 4, 1, 5, 0, 6]) if (drop(c) >= 0) out.push({ to: [drop(c), c] });
      return out;
    };
    game.quick = (want) => (!game.won && ok(...want.to) && drop(want.to[1]) === want.to[0] ? { to: want.to } : null);
    game.gain = () => 0;
    game.score = () => {
      const me = game.turn;
      let s = 0;
      for (let r = 0; r < 6; r++) if (b[r][3]) s += b[r][3] === me ? 3 : -3;
      for (const [dr, dc] of [[0, 1], [1, 0], [1, 1], [1, -1]])
        for (let r = 0; r < 6; r++)
          for (let c = 0; c < 7; c++) {
            if (!ok(r + 3 * dr, c + 3 * dc)) continue;
            let [mine, theirs] = [0, 0];
            for (let k = 0; k < 4; k++) {
              const v = b[r + k * dr][c + k * dc];
              if (v === me) mine++;
              else if (v) theirs++;
            }
            if (!theirs) s += [0, 1, 4, 20][mine] ?? 0;
            if (!mine) s -= [0, 1, 4, 20][theirs] ?? 0;
          }
      return s;
    };
    game.dead = (ply) => (game.won ? -100000 + ply : 0);
    const who = (s) => (s === "r" ? say("red") : say("yellow"));
    game.status = () => {
      if (game.won) return { over: true, winner: game.won.side, reason: "four", check: false, text: say("four", who(game.won.side)) };
      if (game.history.length === 42) return { over: true, winner: null, reason: "full", check: false, text: say("full") };
      return ongoing(game.turn, who);
    };
    game.view = (api, options) => {
      const pieces = [];
      for (let r = 0; r < 6; r++) for (let c = 0; c < 7; c++) if (b[r][c]) pieces.push({ at: [r, c], tone: b[r][c] === "r" ? "red" : "yellow", scale: 0.4 });
      const S = 44;
      const over = (game.won?.line ?? []).map(([r, c]) => ({ circle: [c * S + S / 2, r * S + S / 2, S * 0.27], stroke: "#ffffff", width: 3, opacity: 0.9 }));
      const last = api.last;
      // A tap anywhere in a column drops into it.
      const press = tapper(api, options, (spot) => {
        const r = drop(spot[1]);
        if (r >= 0 && api.play({ to: [r, spot[1]] })) options.move?.(api.last);
      });
      return g.board({ rows: 6, cols: 7, cell: S, grid: "holes", pieces, last: last ? [last.to] : [], over, press });
    };
    return restore(game, saved, table(game));
  };

  // ---- checkers (English draughts) ----
  // Captures are compulsory and a capturing piece jumps on until it cannot; a man crowned on the
  // far row stops there. Forty moves each without a capture or a man moving is a draw.
  g.checkers = (saved) => {
    const ok = inside(8, 8);
    const start = Array.from({ length: 8 }, (_, r) => Array.from({ length: 8 }, (_, c) => ((r + c) % 2 ? (r < 3 ? "w" : r > 4 ? "b" : null) : null)));
    const game = { name: "checkers", depth: 8, board: start, turn: "b", history: [], quiet: 0 };
    const b = game.board;
    const side = (p) => (p ? p.toLowerCase() : null);
    const crowned = (p) => p === p.toUpperCase();
    const dirs = (p) => (crowned(p) ? BISHOP : side(p) === "b" ? [[-1, -1], [-1, 1]] : [[1, -1], [1, 1]]);
    const far = (who) => (who === "b" ? 0 : 7);
    const jumps = (from, p) => {
      const out = [];
      const walk = (r, c, path, taken) => {
        let more = false;
        for (const [dr, dc] of dirs(p)) {
          const [mr, mc, lr, lc] = [r + dr, c + dc, r + 2 * dr, c + 2 * dc];
          if (!ok(lr, lc) || b[lr][lc] || side(b[mr][mc]) !== other(side(p), "b", "w") || taken.some((t) => same(t, [mr, mc]))) continue;
          more = true;
          const [nextPath, nextTaken] = [[...path, [lr, lc]], [...taken, [mr, mc]]];
          if (!crowned(p) && lr === far(side(p))) out.push({ from, to: [lr, lc], path: nextPath, taken: nextTaken });
          else walk(lr, lc, nextPath, nextTaken);
        }
        if (!more && taken.length) out.push({ from, to: [r, c], path, taken });
      };
      b[from[0]][from[1]] = null;
      walk(from[0], from[1], [], []);
      b[from[0]][from[1]] = p;
      return out;
    };
    game.moves = () => {
      const me = game.turn;
      const takes = [];
      const steps = [];
      for (let r = 0; r < 8; r++)
        for (let c = 0; c < 8; c++) {
          const p = b[r][c];
          if (side(p) !== me) continue;
          takes.push(...jumps([r, c], p));
          for (const [dr, dc] of dirs(p)) if (ok(r + dr, c + dc) && !b[r + dr][c + dc]) steps.push({ from: [r, c], to: [r + dr, c + dc] });
        }
      return takes.length ? takes : steps;
    };
    game.make = (m) => {
      const p = b[m.from[0]][m.from[1]];
      const captured = (m.taken ?? []).map(([y, x]) => b[y][x]);
      for (const [y, x] of m.taken ?? []) b[y][x] = null;
      const crown = !crowned(p) && m.to[0] === far(side(p));
      b[m.from[0]][m.from[1]] = null;
      b[m.to[0]][m.to[1]] = crown ? p.toUpperCase() : p;
      game.history.push({ move: m, captured, crown, quiet: game.quiet });
      game.quiet = captured.length || !crowned(p) ? 0 : game.quiet + 1;
      game.turn = other(game.turn, "b", "w");
    };
    game.unmake = () => {
      const undo = game.history.pop();
      if (!undo) return;
      const m = undo.move;
      const p = b[m.to[0]][m.to[1]];
      b[m.to[0]][m.to[1]] = null;
      b[m.from[0]][m.from[1]] = undo.crown ? p.toLowerCase() : p;
      (m.taken ?? []).forEach(([y, x], i) => (b[y][x] = undo.captured[i]));
      game.quiet = undo.quiet;
      game.turn = other(game.turn, "b", "w");
    };
    game.quick = (want) =>
      want.from ? game.moves().find((m) => same(m.from, want.from) && same(m.to, want.to) && (!want.path || stringifyJSON(m.path) === stringifyJSON(want.path))) : null;
    game.drawn = () => game.quiet >= 80;
    game.gain = (m) => 100 * (m.taken?.length ?? 0) + (!crowned(b[m.from[0]][m.from[1]]) && m.to[0] === far(game.turn) ? 50 : 0);
    game.score = () => {
      let s = 0;
      for (let r = 0; r < 8; r++)
        for (let c = 0; c < 8; c++) {
          const p = b[r][c];
          if (!p) continue;
          const v = crowned(p) ? 175 : 100 + 4 * (side(p) === "b" ? 7 - r : r);
          s += side(p) === game.turn ? v : -v;
        }
      return s;
    };
    game.dead = (ply) => -100000 + ply;
    game.status = () => {
      const turn = game.turn;
      const list = game.legal();
      if (!list.length) {
        const winner = other(turn, "b", "w");
        return { over: true, winner, reason: "no-moves", check: false, text: say("wins", stoneSide(winner)) };
      }
      if (game.drawn()) return { over: true, winner: null, reason: "forty", check: false, text: say("forty") };
      return ongoing(turn, stoneSide, list[0].taken ? say("capture", stoneSide(turn)) : undefined);
    };
    game.view = (api, options) => {
      const pieces = [];
      for (let r = 0; r < 8; r++)
        for (let c = 0; c < 8; c++) {
          const p = b[r][c];
          if (p) pieces.push({ at: [r, c], tone: side(p) === "b" ? "dark" : "light", ring: side(p) === "b" ? "#ffffff" : "#2a2933", label: crowned(p) ? "♛" : undefined, font: 18, scale: 0.4 });
        }
      const last = api.last;
      // Two captures can start and end on the same squares: the player taps each landing in turn,
      // and the move plays once only one route is left.
      const route = (m) => m.path ?? [m.to];
      const open = () => (selected ? api.moves(selected).filter((m) => landed.every((at, i) => same(route(m)[i], at))) : []);
      if (selected && !open().length) [selected, landed] = [null, []];
      const press = tapper(api, options, (at) => {
        const next = open().filter((m) => same(route(m)[landed.length], at));
        if (next.length) {
          landed.push(at);
          if (next.length > 1) return;
          [selected, landed] = [null, []];
          api.play(next[0]);
          options.move?.(api.last);
          return;
        }
        [selected, landed] = [api.moves(at).length ? at : null, []];
      });
      return g.board({
        rows: 8,
        cols: 8,
        grid: "checker",
        flip: options.flip ?? options.you === "w",
        pieces,
        pick: landed.at(-1) ?? selected,
        last: last ? [last.from, ...route(last)] : [],
        hints: open().map((m) => route(m)[landed.length]),
        press,
      });
    };
    let selected = null;
    let landed = [];
    return restore(game, saved, table(game));
  };

  // ---- shogi ----
  // Sente (uppercase) sits at the bottom and moves first; "+" marks a promoted piece. Captured
  // pieces go to the hand and can be dropped back. Two pawns on a file, dead drops and a pawn drop
  // that mates are out. Known limit: no repetition (sennichite) or impasse; add when someone plays one.
  const SG_START = ["lnsgkgsnl", ".r.....b.", "ppppppppp", ".........", ".........", ".........", "PPPPPPPPP", ".B.....R.", "LNSGKGSNL"];
  const [F, FL, FR, L, R, B, BL, BR] = [[-1, 0], [-1, -1], [-1, 1], [0, -1], [0, 1], [1, 0], [1, -1], [1, 1]];
  const GOLD = [F, FL, FR, L, R, B];
  const SG_STEPS = { K: KING, G: GOLD, S: [F, FL, FR, BL, BR], P: [F], "+S": GOLD, "+N": GOLD, "+L": GOLD, "+P": GOLD, "+R": [FL, FR, BL, BR], "+B": [F, L, R, B] };
  const SG_SLIDES = { L: [F], R: [F, L, R, B], B: [FL, FR, BL, BR], "+R": [F, L, R, B], "+B": [FL, FR, BL, BR] };
  const SG_VALUE = { P: 100, L: 300, N: 350, S: 500, G: 550, B: 800, R: 1000, "+P": 550, "+L": 550, "+N": 550, "+S": 550, "+B": 1100, "+R": 1300, K: 0 };
  const SG_NAME = { K: "玉", R: "飛", B: "角", G: "金", S: "銀", N: "桂", L: "香", P: "歩", "+R": "龍", "+B": "馬", "+S": "全", "+N": "圭", "+L": "杏", "+P": "と" };
  const HAND = ["R", "B", "G", "S", "N", "L", "P"];
  g.shogi = (saved) => {
    const ok = inside(9, 9);
    const game = {
      name: "shogi",
      depth: 3,
      board: SG_START.map((row) => [...row].map((ch) => (ch === "." ? null : ch))),
      turn: "s",
      hands: { s: Object.fromEntries(HAND.map((k) => [k, 0])), g: Object.fromEntries(HAND.map((k) => [k, 0])) },
      history: [],
    };
    const b = game.board;
    const side = (p) => (p ? (p.at(-1) === p.at(-1).toUpperCase() ? "s" : "g") : null);
    const kind = (p) => p.at(-1).toUpperCase();
    const type = (p) => (p[0] === "+" ? "+" : "") + kind(p);
    const ahead = (who) => (who === "s" ? 1 : -1);
    const zone = (who, r) => (who === "s" ? r <= 2 : r >= 6);
    // A pawn or lance on the last rank, or a knight on the last two, could never move again.
    const stuck = (k, who, r) => {
      const depth = who === "s" ? r : 8 - r;
      return ((k === "P" || k === "L") && depth === 0) || (k === "N" && depth <= 1);
    };
    const own = (who, k) => (who === "s" ? k : k.toLowerCase());
    const targets = (r, c) => {
      const p = b[r][c];
      const who = side(p);
      const t = type(p);
      const d = ahead(who);
      const out = [];
      const add = (y, x) => ok(y, x) && side(b[y][x]) !== who && out.push([y, x]);
      for (const [dr, dc] of SG_STEPS[t] ?? []) add(r + dr * d, c + dc);
      if (t === "N") for (const dc of [-1, 1]) add(r - 2 * d, c + dc);
      for (const [dr, dc] of SG_SLIDES[t] ?? [])
        for (let y = r + dr * d, x = c + dc; ok(y, x); y += dr * d, x += dc) {
          if (side(b[y][x]) === who) break;
          out.push([y, x]);
          if (b[y][x]) break;
        }
      return out;
    };
    const king = (who) => {
      for (let r = 0; r < 9; r++) for (let c = 0; c < 9; c++) if (b[r][c] === own(who, "K")) return [r, c];
      return null;
    };
    // Looks out from the square: the first piece each way, and the two knight squares.
    const attacked = (r, c, by) => {
      const d = ahead(by);
      for (const [dr, dc] of KING)
        for (let y = r + dr, x = c + dc, far = 1; ok(y, x); y += dr, x += dc, far++) {
          const q = b[y][x];
          if (!q) continue;
          if (side(q) === by) {
            // The piece's move towards the square, in its own side's forward.
            const want = ([a, e]) => a === -dr * d && e === -dc;
            if ((far === 1 && (SG_STEPS[type(q)] ?? []).some(want)) || (SG_SLIDES[type(q)] ?? []).some(want)) return true;
          }
          break;
        }
      for (const dc of [-1, 1]) {
        const [y, x] = [r + 2 * d, c + dc];
        if (ok(y, x) && b[y][x] === own(by, "N")) return true;
      }
      return false;
    };
    const inCheck = (who) => {
      const at = king(who);
      return at ? attacked(at[0], at[1], other(who, "s", "g")) : true;
    };
    const pseudo = () => {
      const me = game.turn;
      const out = [];
      const pawnFiles = new Set();
      for (let r = 0; r < 9; r++)
        for (let c = 0; c < 9; c++) {
          const p = b[r][c];
          if (side(p) !== me) continue;
          if (p === own(me, "P")) pawnFiles.add(c);
          const promotable = p[0] !== "+" && !["K", "G"].includes(kind(p));
          for (const to of targets(r, c)) {
            if (promotable && (zone(me, r) || zone(me, to[0]))) {
              out.push({ from: [r, c], to, promo: true });
              if (!stuck(kind(p), me, to[0])) out.push({ from: [r, c], to, promo: false });
            } else out.push({ from: [r, c], to });
          }
        }
      for (const k of HAND) {
        if (!game.hands[me][k]) continue;
        for (let r = 0; r < 9; r++)
          for (let c = 0; c < 9; c++) if (!b[r][c] && !stuck(k, me, r) && !(k === "P" && pawnFiles.has(c))) out.push({ drop: k, to: [r, c] });
      }
      return out;
    };
    game.make = (m) => {
      const me = game.turn;
      const [tr, tc] = m.to;
      const undo = { move: m, captured: b[tr][tc] };
      if (m.drop) {
        game.hands[me][m.drop]--;
        b[tr][tc] = own(me, m.drop);
      } else {
        const p = b[m.from[0]][m.from[1]];
        if (undo.captured) game.hands[me][kind(undo.captured)]++;
        b[tr][tc] = m.promo ? "+" + p : p;
        b[m.from[0]][m.from[1]] = null;
      }
      game.turn = other(me, "s", "g");
      game.history.push(undo);
    };
    game.unmake = () => {
      const undo = game.history.pop();
      if (!undo) return;
      const m = undo.move;
      const me = (game.turn = other(game.turn, "s", "g"));
      const [tr, tc] = m.to;
      if (m.drop) game.hands[me][m.drop]++;
      else {
        b[m.from[0]][m.from[1]] = m.promo ? b[tr][tc].slice(1) : b[tr][tc];
        if (undo.captured) game.hands[me][kind(undo.captured)]--;
      }
      b[tr][tc] = m.drop ? null : undo.captured;
    };
    const anyLegal = () => {
      const me = game.turn;
      return pseudo().some((m) => {
        game.make(m);
        const safe = !inCheck(me);
        game.unmake();
        return safe;
      });
    };
    game.moves = () => {
      const me = game.turn;
      return pseudo().filter((m) => {
        game.make(m);
        // A dropped pawn may give check, never mate.
        const fine = !inCheck(me) && !(m.drop === "P" && inCheck(game.turn) && !anyLegal());
        game.unmake();
        return fine;
      });
    };
    game.quick = (want) => {
      if (want.drop) return HAND.includes(want.drop) && game.hands[game.turn][want.drop] > 0 && ok(...want.to) && !b[want.to[0]][want.to[1]] ? { drop: want.drop, to: want.to } : null;
      const p = want.from && b[want.from[0]][want.from[1]];
      if (side(p) !== game.turn || !targets(...want.from).some((t) => same(t, want.to))) return null;
      return want.promo === undefined ? { from: want.from, to: want.to } : { from: want.from, to: want.to, promo: !!want.promo };
    };
    game.gain = (m) => {
      const q = b[m.to[0]][m.to[1]];
      return (m.promo ? 400 : 0) + (q ? 10 * (kind(q) === "K" ? 100000 : SG_VALUE[type(q)]) - (m.drop ? 0 : SG_VALUE[type(b[m.from[0]][m.from[1]])]) : 0);
    };
    game.dead = (ply) => -100000 + ply;
    game.score = () => {
      let s = 0;
      for (const row of b) for (const p of row) if (p) s += (side(p) === "s" ? 1 : -1) * SG_VALUE[type(p)];
      for (const k of HAND) s += 1.1 * SG_VALUE[k] * (game.hands.s[k] - game.hands.g[k]);
      return game.turn === "s" ? s : -s;
    };
    const who = (s) => (s === "s" ? say("sente") : say("gote"));
    game.status = () => {
      const turn = game.turn;
      const check = inCheck(turn);
      if (!game.legal().length) {
        const winner = other(turn, "s", "g");
        return { over: true, winner, reason: "checkmate", check, text: say("shogiMate", who(winner)) };
      }
      return { over: false, winner: null, reason: null, check, text: check ? say("shogiCheck", who(turn)) : say("turn", who(turn)) };
    };
    Object.defineProperty(game, "hand", { value: (s) => ({ ...game.hands[s] }) });
    let selected = null;
    let dropping = null;
    let asking = null;
    game.view = (api, options) => {
      const S = 36;
      const pad = 44;
      const flip = options.flip ?? options.you === "g";
      const bottom = flip ? "g" : "s";
      const spot = (r, c) => {
        const [y, x] = flip ? [8 - r, 8 - c] : [r, c];
        return [x * S + S / 2, pad + y * S + S / 2];
      };
      const token = (p, extra) => ({
        tone: side(p) === "s" ? "ivory" : "#ebe1cd",
        shape: "pentagon",
        down: side(p) !== bottom,
        label: SG_NAME[type(p)] === "玉" && side(p) === "g" ? "王" : SG_NAME[type(p)],
        ink: p[0] === "+" ? RED_INK : INKS.ivory,
        font: 17,
        scale: 0.4,
        ...extra,
      });
      const pieces = [];
      for (let r = 0; r < 9; r++) for (let c = 0; c < 9; c++) if (b[r][c]) pieces.push({ at: [r, c], ...token(b[r][c]) });
      // Each hand sits on its own side: the pieces held, a count when more than one.
      const under = [];
      const over = [];
      const hands = {};
      for (const s of ["s", "g"]) {
        const y = s === bottom ? pad + 9 * S + pad / 2 : pad / 2;
        hands[s] = HAND.filter((k) => game.hands[s][k]);
        hands[s].forEach((k, i) => {
          const x = S / 2 + i * S;
          if (dropping === k && s === game.turn) under.push({ rect: [i * S + 2, y - pad / 2 + 4, S - 4, pad - 8], fill: "accent", opacity: 0.34, radius: 6 });
          piece(over, x, y, S, token(own(s, k), { scale: 0.36 }));
          if (game.hands[s][k] > 1) over.push({ circle: [x + S * 0.3, y + S * 0.26, 7], fill: "accent" }, { label: [x + S * 0.3, y + S * 0.26, game.hands[s][k]], fill: "#ffffff", size: 10 });
        });
      }
      // Undo or a move made elsewhere can leave the choice, the pick or the drop behind.
      if (asking && !api.moves(asking.from).some((m) => same(m.to, asking.to) && m.promo)) asking = null;
      if (selected && side(b[selected[0]][selected[1]]) !== game.turn) selected = null;
      if (dropping && !game.hands[game.turn][dropping]) dropping = null;
      if (asking) {
        // Promote or not: both faces over the square, the rest of the board dimmed.
        over.push({ rect: [0, pad, 9 * S, 9 * S], fill: "text", opacity: 0.18 });
        const [x, y] = spot(...asking.to);
        const p = b[asking.from[0]][asking.from[1]];
        asking.at = [Math.min(Math.max(x - S * 0.55, S * 0.6), 9 * S - S * 1.7), Math.min(Math.max(x + S * 0.55, S * 1.7), 9 * S - S * 0.6)].map((cx) => [cx, y]);
        asking.at.forEach(([cx, cy], i) => {
          over.push({ circle: [cx, cy, S * 0.52], fill: "surface", stroke: "accent", width: 2 });
          piece(over, cx, cy, S, token(i ? p : "+" + p, { scale: 0.38 }));
        });
      }
      const last = api.last;
      const play = (want) => {
        selected = dropping = asking = null;
        if (api.play(want)) options.move?.(api.last);
      };
      const hints = selected ? api.moves(selected).map((m) => m.to) : dropping ? game.legal().filter((m) => m.drop === dropping).map((m) => m.to) : [];
      const press = (at, p) => {
        if (api.status().over || (options.you && api.turn !== options.you)) return;
        if (asking) {
          const pick = asking.at.findIndex(([cx, cy]) => Math.hypot(p.x - cx, p.y - cy) <= S * 0.55);
          if (pick >= 0) return play({ from: asking.from, to: asking.to, promo: pick === 0 });
          asking = null;
          return;
        }
        if (!at) {
          const s = p.y < pad ? (bottom === "s" ? "g" : "s") : bottom;
          const k = hands[s][Math.floor(p.x / S)];
          selected = null;
          dropping = s === game.turn && k && dropping !== k ? k : null;
          return;
        }
        if (dropping) {
          if (game.legal().some((m) => m.drop === dropping && same(m.to, at))) return play({ drop: dropping, to: at });
          dropping = null;
        }
        if (selected) {
          const choices = api.moves(selected).filter((m) => same(m.to, at));
          if (choices.length > 1) {
            asking = { from: selected, to: at };
            selected = null;
            return;
          }
          if (choices.length) return play(choices[0]);
        }
        selected = side(b[at[0]][at[1]]) === game.turn ? at : null;
      };
      return g.board({
        rows: 9,
        cols: 9,
        cell: S,
        top: pad,
        bottom: pad,
        grid: "squares",
        flip,
        under,
        pieces,
        pick: selected,
        last: last ? (last.from ? [last.from, last.to] : [last.to]) : [],
        hints,
        alert: api.status().check ? king(game.turn) : null,
        over,
        press,
      });
    };
    const api = table(game);
    Object.defineProperty(api, "hands", { get: () => ({ s: game.hand("s"), g: game.hand("g") }), enumerable: true });
    return restore(game, saved, api);
  };
})();
