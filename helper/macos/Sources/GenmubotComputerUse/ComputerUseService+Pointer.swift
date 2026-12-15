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
        try validateClickMethod(
            clickMethod,
            hasElementIndex: elementIndex != nil
        )
        try validateSkyClickArguments(
            method: clickMethod,
            mouseButton: mouseButton,
            clickCount: clickCount
        )

        let snapshot = try currentSnapshot(for: query)
        let button = MouseButtonKind(rawValue: mouseButton.lowercased()) ?? .left
        if elementIndex == nil, !snapshot.observation.includeScreenshot {
            throw ComputerUseError.stateUnavailable(SnapshotObservationOptions.screenshotOmittedNote + "; request a screenshot before screenshot-coordinate actions")
        }

        if let elementIndex {
            let record = try lookupElement(snapshot: snapshot, index: elementIndex)
            guard let windowPoint = clickPoint(for: record, snapshot: snapshot) else {
                throw ComputerUseError.stateUnavailable("element \(elementIndex) has no clickable frame")
            }
            let targetPoint = try windowPointToGlobalPoint(snapshot: snapshot, point: windowPoint)
            switch clickMethod {
            case .auto:
                if !(try performAXClickSequence(
                    on: record,
                    snapshot: snapshot,
                    button: button,
                    clickCount: clickCount,
                    includeNearbyHitTesting: true,
                    allowActivationFallback: true
                )) {
                    try performNonAXClickFallback(
                        at: targetPoint,
                        button: button,
                        clickCount: clickCount,
                        snapshot: snapshot
                    )
                }
            case .accessibility:
                guard try performAXClickSequence(
                    on: record,
                    snapshot: snapshot,
                    button: button,
                    clickCount: clickCount,
                    includeNearbyHitTesting: true,
                    allowActivationFallback: true
                ) else {
                    throw ComputerUseError.message(
                        "click_method 'accessibility' could not click element_index=\(elementIndex)"
                    )
                }
            case .appPost, .skyClick:
                try performExplicitMouseClick(
                    method: clickMethod,
                    at: targetPoint,
                    windowPoint: windowPoint,
                    button: button,
                    clickCount: clickCount,
                    targetDescription: "element_index=\(elementIndex)",
                    snapshot: snapshot
                )
            }
        } else if let x, let y {
            let screenshotPoint = CGPoint(x: x, y: y)
            let point = try screenshotPixelToWindowPointInSnapshot(snapshot: snapshot, point: screenshotPoint)
            let targetPoint = try windowPointToGlobalPoint(snapshot: snapshot, point: point)
            switch clickMethod {
            case .auto:
                let candidates = try clickCandidates(at: point, in: snapshot)
                var handled = false
                for record in candidates {
                    if try performAXClickSequence(
                        on: record,
                        snapshot: snapshot,
                        button: button,
                        clickCount: clickCount,
                        includeNearbyHitTesting: false,
                        allowActivationFallback: false,
                        clickPoint: point
                    ) {
                        handled = true
                        break
                    }
                }

                if !handled {
                    try performNonAXClickFallback(
                        at: targetPoint,
                        button: button,
                        clickCount: clickCount,
                        snapshot: snapshot
                    )
                }
            case .accessibility:
                throw ComputerUseError.message("click_method 'accessibility' requires element_index")
            case .appPost, .skyClick:
                try performExplicitMouseClick(
                    method: clickMethod,
                    at: targetPoint,
                    windowPoint: point,
                    button: button,
                    clickCount: clickCount,
                    targetDescription: "x=\(Int(screenshotPoint.x)) y=\(Int(screenshotPoint.y))",
                    snapshot: snapshot
                )
            }
        } else {
            throw ComputerUseError.invalidArguments("click requires either element_index or x/y")
        }

        return try actionResult(for: query)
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

        try computerOperation.check(); try requireUsableComputerUseSession()
        let result = AXUIElementPerformAction(element, rawAction as CFString)
        guard result == .success else {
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

    func debugClickDecision(_ message: String) {
        guard inputFallbackDebugEnabled(environment: ProcessInfo.processInfo.environment) else {
            return
        }

        fputs("[genmubot-computer-use] click decision \(message)\n", stderr)
    }

    func clickDebugDescription(_ record: ElementRecord) -> String {
        let role = record.element.flatMap { stringValue(of: $0, attribute: kAXRoleAttribute) } ?? "nil"
        let actions = record.rawActions.joined(separator: ",")
        let frame = record.localFrame.map { "x=\(Int($0.minX)) y=\(Int($0.minY)) w=\(Int($0.width)) h=\(Int($0.height))" } ?? "nil"
        return "index=\(record.index) role=\(role) synthetic=\(record.isSyntheticText) actions=[\(actions)] frame=\(frame)"
    }

    private func performScrollEvent(
        at point: CGPoint,
        direction: String,
        pages: Double,
        snapshot: AppSnapshot
    ) throws {
        let eventPoint = inputEventPoint(fromScreenStatePoint: point)

        guard let windowID = snapshot.targetWindowID, let bounds = snapshot.windowBounds else {
            throw ComputerUseError.stateUnavailable("scroll needs a current on-screen window. Run get_app_state again.")
        }

        try InputSimulation.scrollTargeted(
            at: eventPoint,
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

    private func performNonAXClickFallback(
        at point: CGPoint,
        button: MouseButtonKind,
        clickCount: Int,
        snapshot: AppSnapshot
    ) throws {
        let eventPoint = inputEventPoint(fromScreenStatePoint: point)

        // A background window swallows the first posted click. SkyLight's recipe gets past that.
        if button == .left, (1...2).contains(clickCount), SkyLightSPI.shared.capability.isAvailable,
           let bounds = snapshot.windowBounds, let windowID = snapshot.targetWindowID {
            try InputSimulation.clickWithSkyLight(
                at: eventPoint,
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
                at: eventPoint,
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
        method: ClickMethod,
        at point: CGPoint,
        windowPoint: CGPoint,
        button: MouseButtonKind,
        clickCount: Int,
        targetDescription: String,
        snapshot: AppSnapshot
    ) throws {
        let eventPoint = inputEventPoint(fromScreenStatePoint: point)

        switch method {
        case .appPost:
            debugClickDecision("requested=app_post executed=pid_post target=\(targetDescription)")
            try InputSimulation.clickTargeted(
                at: eventPoint,
                button: button,
                clickCount: clickCount,
                pid: snapshot.app.pid
            )
        case .skyClick:
            guard let windowBounds = snapshot.windowBounds, let windowID = snapshot.targetWindowID else {
                throw ComputerUseError.stateUnavailable(
                    "click_method 'sky_click' requires a current on-screen target window. Run get_app_state again."
                )
            }
            debugClickDecision("requested=sky_click executed=skylight_pid_post target=\(targetDescription)")
            try InputSimulation.clickWithSkyLight(
                at: eventPoint,
                windowPoint: windowPoint,
                windowBounds: windowBounds,
                windowID: windowID,
                clickCount: clickCount,
                pid: snapshot.app.pid
            )
        case .auto, .accessibility:
            throw ComputerUseError.message(
                "click_method '\(method.rawValue)' is not a direct mouse event method"
            )
        }
    }
}
