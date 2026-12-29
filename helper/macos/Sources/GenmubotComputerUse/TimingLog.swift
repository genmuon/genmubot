// SPDX-License-Identifier: AGPL-3.0-only
import Foundation

/// The fixed gaps in the input recipes, as the benchmark on macOS 27 verified them.
enum InputTiming {
    // Benchmark on macOS 27 (30-50 cycles each, covered Chrome, exact-once
    // clicks): focus settle 0 ms and click scale 0.05 still pass; click scale 0
    // fails every click and poisons the next key cycle. These values keep a 2x
    // margin over the passing minimum. Focus records and CGEvents travel
    // different channels, which is why a small gap between them stays.
    /// Gap after a synthetic focus / defocus record (sky_click and sky_key). Was 40 ms.
    static let focusRecordSettle = 0.010
    /// Multiplier for the sky_click recipe gaps (move/primer/click pairs) and the renderer settle. Was 1.
    static let skyClickDelayScale = 0.2
    /// Gap between Unicode chunks in type_text, for app/toolkit compatibility.
    static let typeChunkDelay = 0.020
    /// Gap after a press_key chord, because the target may process its event queue asynchronously.
    static let pressKeySettle = 0.100
}
