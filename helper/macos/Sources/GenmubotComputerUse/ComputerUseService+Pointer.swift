// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import Foundation

extension ComputerUseService {
    public func click(
        app query: String,
        elementIndex: String?,
        x: Double?,
        y: Double?,
        clickCount: Int,
        mouseButton: String,
        clickMethod: ClickMethod = .auto
    ) throws -> ToolCallResult {
        guard (1...3).contains(clickCount) else {
            throw ComputerUseError.invalidArguments("click_count must be an integer from 1 to 3")
        }
        try validateSkyClickArguments(
            method: clickMethod,
            mouseButton: mouseButton,
            clickCount: clickCount
        )

        let snapshot = try currentSnapshot(for: query)
        let button = MouseButtonKind(rawValue: mouseButton.lowercased()) ?? .left
        if let windowPoint = try clickThroughAccessibility(
            in: snapshot,
            elementIndex: elementIndex,
            x: x,
            y: y,
            clickCount: clickCount,
            button: button,
            clickMethod: clickMethod
        ) {
            let targetPoint = try windowPointToGlobalPoint(snapshot: snapshot, point: windowPoint)
            if clickMethod == .auto {
                try performNonAXClickFallback(at: targetPoint, button: button, clickCount: clickCount, snapshot: snapshot)
            } else {
                try performExplicitMouseClick(at: targetPoint, windowPoint: windowPoint, clickCount: clickCount, snapshot: snapshot)
            }
        }

        return try actionResult(for: query)
    }

    /// Clicks through accessibility where an action does exactly what was asked. Returns the window point
    /// that still needs a real click, or nil when none does.
    func clickThroughAccessibility(
        in snapshot: AppSnapshot,
        elementIndex: String?,
        x: Double?,
        y: Double?,
        clickCount: Int,
        button: MouseButtonKind,
        clickMethod: ClickMethod
    ) throws -> CGPoint? {
        if elementIndex == nil, !snapshot.observation.includeScreenshot {
            throw ComputerUseError.stateUnavailable(SnapshotObservationOptions.screenshotOmittedNote + "; request a screenshot before screenshot-coordinate actions")
        }

        let throughAccessibility = clickMethod == .auto
        let goesToPicture = isSentToPicturedWindow(button, clickCount)
        func press(_ record: ElementRecord) throws -> Bool {
            try throughAccessibility && performAXClick(on: record, snapshot: snapshot, button: button, clickCount: clickCount)
        }

        guard let elementIndex else {
            guard let x, let y else {
                throw ComputerUseError.invalidArguments("click requires either element_index or x/y")
            }
            let point = try screenshotPixelToWindowPointInSnapshot(snapshot: snapshot, point: CGPoint(x: x, y: y))
            guard throughAccessibility, let hit = try hitTestElement(at: point, in: snapshot),
                  let isPictured = isInPicturedWindow(hit, snapshot)
            else {
                return point
            }
            if isPictured {
                return try press(hit) ? nil : point
            }
            guard goesToPicture else {
                throw ComputerUseError.stateUnavailable("A menu, popover or other window of the app is over that point, so it was not clicked. Close it and run get_app_state again.")
            }
            return point
        }

        let record = try lookupElement(snapshot: snapshot, index: elementIndex)
        if throughAccessibility, button == .left, isSnapshotRootRole(record.role) {
            // The window itself was named, not what is in the middle of it.
            guard try activateClickTarget(record) else {
                throw ComputerUseError.stateUnavailable("element \(elementIndex) is a window and did not come forward. Click what you need in it.")
            }
            return nil
        }
        if try press(record) {
            return nil
        }
        guard record.localFrame != nil else {
            throw ComputerUseError.stateUnavailable("element \(elementIndex) has no clickable frame")
        }
        if goesToPicture, isInPicturedWindow(record, snapshot) == false {
            throw ComputerUseError.stateUnavailable("element \(elementIndex) is in a menu, popover or other window over the one in the screenshot, and a click there would land under it. Fill a field with set_value, run one of its listed actions with perform_secondary_action, or reach it with press_key.")
        }
        guard let visible = visibleFrame(of: record, snapshot: snapshot) else {
            throw ComputerUseError.stateUnavailable("element \(elementIndex) is hidden or scrolled out of view. Scroll until it shows and click it by the index it has then.")
        }
        let target = try clickTarget(for: record, in: visible, goesToPicture: goesToPicture, snapshot: snapshot)
        if let hit = target.hit, try press(hit) {
            return nil
        }
        return target.point
    }

    public func performSecondaryAction(app query: String, elementIndex: String, action: String) throws -> ToolCallResult {
        let snapshot = try currentSnapshot(for: query)
        let record = try lookupElement(snapshot: snapshot, index: elementIndex)

        guard let rawAction = matchingAction(requested: action, record: record) else {
            throw ComputerUseError.message(invalidSecondaryActionMessage(action: action, record: record))
        }

        guard let element = record.element else {
            throw ComputerUseError.stateUnavailable("element \(elementIndex) has no backing accessibility object")
        }

        let result = try performAXAction(element, rawAction)
        guard reachedApp(result) else {
            throw ComputerUseError.message("AXUIElementPerformAction failed with \(result.rawValue)")
        }

        pauseBeforeReadBack(0.15)
        return try actionResult(for: query)
    }

    public func scroll(app query: String, direction: String, elementIndex: String, pages: Double) throws -> ToolCallResult {
        let normalized = direction.lowercased()
        guard ["up", "down", "left", "right"].contains(normalized) else {
            throw ComputerUseError.message("Invalid scroll direction: \(direction)")
        }
        guard pages.isFinite, pages > 0 else {
            throw ComputerUseError.message("pages must be > 0")
        }

        let snapshot = try currentSnapshot(for: query)
        let record = try lookupElement(snapshot: snapshot, index: elementIndex)

        // Always the wheel: TextEdit's scroll area lists page actions, then refuses them or lands elsewhere.
        guard let point = try globalPoint(for: record, snapshot: snapshot) else {
            throw ComputerUseError.stateUnavailable("element \(elementIndex) has no scrollable frame")
        }
        try performScrollEvent(
            at: point,
            direction: normalized,
            pages: pages,
            snapshot: snapshot
        )

        return try actionResult(for: query)
    }

    public func drag(app query: String, fromX: Double, fromY: Double, toX: Double, toY: Double) throws -> ToolCallResult {
        let snapshot = try currentSnapshot(for: query)
        guard snapshot.observation.includeScreenshot else {
            throw ComputerUseError.stateUnavailable(SnapshotObservationOptions.screenshotOmittedNote + "; request a screenshot before screenshot-coordinate actions")
        }

        let start = try screenshotToGlobalPoint(snapshot: snapshot, x: fromX, y: fromY)
        let end = try screenshotToGlobalPoint(snapshot: snapshot, x: toX, y: toY)
        try performDragEvent(
            from: start,
            to: end,
            snapshot: snapshot
        )
        return appendingDragDeliveryNote(
            to: try actionResult(for: query)
        )
    }

    private func performScrollEvent(
        at point: CGPoint,
        direction: String,
        pages: Double,
        snapshot: AppSnapshot
    ) throws {
        guard let windowID = snapshot.targetWindowID, let bounds = snapshot.windowBounds else {
            throw ComputerUseError.stateUnavailable("scroll needs a current on-screen window. Run get_app_state again.")
        }

        try InputSimulation.scrollTargeted(
            at: point,
            windowID: windowID,
            windowPoint: CGPoint(x: point.x - bounds.minX, y: point.y - bounds.minY),
            direction: direction,
            pages: pages,
            pid: snapshot.app.pid
        )
    }

    private func performDragEvent(
        from start: CGPoint,
        to end: CGPoint,
        snapshot: AppSnapshot
    ) throws {
        if SkyLightSPI.shared.capability.isAvailable, let bounds = snapshot.windowBounds, let windowID = snapshot.targetWindowID {
            try SkyClickDispatcher.drag(
                target: SkyClickTarget(
                    screenPoint: start,
                    windowPoint: CGPoint(x: start.x - bounds.minX, y: start.y - bounds.minY),
                    windowBounds: bounds,
                    windowID: windowID,
                    pid: snapshot.app.pid
                ),
                to: end
            )
        } else {
            try InputSimulation.dragTargeted(from: start, to: end, pid: snapshot.app.pid)
        }
    }

    /// Whether a real click goes to the pictured window by its number. Any other goes to what is in front at the point.
    private func isSentToPicturedWindow(_ button: MouseButtonKind, _ clickCount: Int) -> Bool {
        button == .left && clickCount <= 2 && SkyLightSPI.shared.capability.isAvailable
    }

    private func performNonAXClickFallback(
        at point: CGPoint,
        button: MouseButtonKind,
        clickCount: Int,
        snapshot: AppSnapshot
    ) throws {
        // A background window swallows the first posted click. SkyLight's recipe gets past that.
        if isSentToPicturedWindow(button, clickCount), let bounds = snapshot.windowBounds, let windowID = snapshot.targetWindowID {
            try InputSimulation.clickWithSkyLight(
                at: point,
                windowPoint: CGPoint(x: point.x - bounds.minX, y: point.y - bounds.minY),
                windowBounds: bounds,
                windowID: windowID,
                clickCount: clickCount,
                pid: snapshot.app.pid
            )
            return
        }

        do {
            try InputSimulation.clickTargeted(
                at: point,
                button: button,
                clickCount: clickCount,
                pid: snapshot.app.pid
            )
            return
        } catch {
            throw ComputerUseError.message(
                "click could not be handled through accessibility or posted to the app. Try click_method sky_click."
            )
        }
    }

    private func performExplicitMouseClick(
        at point: CGPoint,
        windowPoint: CGPoint,
        clickCount: Int,
        snapshot: AppSnapshot
    ) throws {
        guard let windowBounds = snapshot.windowBounds, let windowID = snapshot.targetWindowID else {
            throw ComputerUseError.stateUnavailable(
                "click_method 'sky_click' requires a current on-screen target window. Run get_app_state again."
            )
        }
        try InputSimulation.clickWithSkyLight(
            at: point,
            windowPoint: windowPoint,
            windowBounds: windowBounds,
            windowID: windowID,
            clickCount: clickCount,
            pid: snapshot.app.pid
        )
    }
}
