// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import CoreGraphics
import Foundation

struct SkyClickTarget {
    let screenPoint: CGPoint
    let windowPoint: CGPoint
    let windowBounds: CGRect
    let windowID: CGWindowID
    let pid: pid_t
}

enum SkyClickEventKind: Equatable, Sendable {
    case moved
    case down
    case up

    var cgEventType: CGEventType {
        switch self {
        case .moved:
            return .mouseMoved
        case .down:
            return .leftMouseDown
        case .up:
            return .leftMouseUp
        }
    }
}

enum SkyClickPointKind: Equatable, Sendable {
    case target
    case primer
}

struct SkyClickEventStep: Equatable, Sendable {
    let kind: SkyClickEventKind
    let pointKind: SkyClickPointKind
    let clickState: Int64
    let phase: Int64
    let delayAfter: TimeInterval
}

func skyClickEventRecipe(clickCount: Int) throws -> [SkyClickEventStep] {
    guard (1...2).contains(clickCount) else {
        throw ComputerUseError.message(
            "click_method 'sky_click' supports click_count 1 or 2"
        )
    }

    var steps = [
        SkyClickEventStep(kind: .moved, pointKind: .target, clickState: 0, phase: 2, delayAfter: 0.015),
        SkyClickEventStep(kind: .down, pointKind: .primer, clickState: 1, phase: 1, delayAfter: 0.001),
        SkyClickEventStep(kind: .up, pointKind: .primer, clickState: 1, phase: 2, delayAfter: 0.100),
    ]

    for pairIndex in 1...clickCount {
        steps.append(
            SkyClickEventStep(
                kind: .down,
                pointKind: .target,
                clickState: Int64(pairIndex),
                phase: 3,
                delayAfter: 0.001
            )
        )
        steps.append(
            SkyClickEventStep(
                kind: .up,
                pointKind: .target,
                clickState: Int64(pairIndex),
                phase: 3,
                delayAfter: pairIndex < clickCount ? 0.080 : 0
            )
        )
    }

    return steps
}

/// The window must still exist and belong to the snapshot's process. It does
/// not need to be on-screen: SkyLight routes by window id, so a covered window
/// or one on another Space is a valid target (verified live on macOS 27).
func skyClickWindowMatchesTarget(
    windowInfo: [[String: Any]],
    windowID: CGWindowID,
    pid: pid_t
) -> Bool {
    skyKeyWindowMatchesTarget(windowInfo: windowInfo, windowID: windowID, pid: pid)
}

enum SkyClickDispatcher {
    private static let primerScreenPoint = CGPoint(x: -1, y: -1)
    private static let primerWindowPoint = CGPoint(x: -1, y: -1)
    private static let dispatchLock = NSLock()

    // Raw private event fields used by the Chromium-compatible path.
    private enum EventField {
        static let gesturePhase: UInt32 = 0
        static let clickState: UInt32 = 1
        static let buttonNumber: UInt32 = 3
        static let subtype: UInt32 = 7
        static let targetPID: UInt32 = 40
        static let windowNumber: UInt32 = 51
        static let clickGroupID: UInt32 = 58
        static let windowUnderPointer: UInt32 = 91
        static let handlingWindowUnderPointer: UInt32 = 92
    }

    static func click(
        target: SkyClickTarget,
        clickCount: Int,
        spi: SkyLightSPI = .shared
    ) throws {
        try requireUsableComputerUseSession()
        guard spi.capability.isAvailable else {
            throw ComputerUseError.message(
                "click_method 'sky_click' is unavailable: \(spi.capability.unavailableReason)"
            )
        }

        dispatchLock.lock()
        let start = TimingLog.now()
        defer {
            TimingLog.log("sky_click.total", since: start)
            dispatchLock.unlock()
        }

        try validate(target: target)
        let recipe = try skyClickEventRecipe(clickCount: clickCount)
        guard let source = CGEventSource(stateID: .hidSystemState) else {
            throw ComputerUseError.message("Failed to create SkyLight HID event source.")
        }

        // Cua uses the nanosecond component of wall-clock time here, which is
        // always below one billion. Keep the same narrow raw-field range;
        // WindowServer does not publish field 58's accepted width.
        let clickGroupID = Int64(DispatchTime.now().uptimeNanoseconds % 1_000_000_000)

        let frontmostPID = NSWorkspace.shared.frontmostApplication?.processIdentifier
        let focusContext: SkyLightSyntheticFocusContext?
        if frontmostPID == target.pid {
            focusContext = nil
        } else {
            focusContext = try spi.beginSyntheticTargetFocus(
                targetPID: target.pid,
                targetWindowID: target.windowID
            )
        }

        do {
            for step in recipe {
                if step.kind.cgEventType == .leftMouseDown { try computerOperation.check() }
                try requireUsableComputerUseSession()
                let screenPoint = step.pointKind == .target ? target.screenPoint : primerScreenPoint
                let windowPoint = step.pointKind == .target ? target.windowPoint : primerWindowPoint
                guard let event = CGEvent(
                    mouseEventSource: source,
                    mouseType: step.kind.cgEventType,
                    mouseCursorPosition: screenPoint,
                    mouseButton: .left
                ) else {
                    throw ComputerUseError.message(
                        "Failed to create sky_click mouse event \(step.kind.cgEventType.rawValue)."
                    )
                }

                try stamp(
                    event,
                    target: target,
                    windowPoint: windowPoint,
                    clickState: step.clickState,
                    phase: step.phase,
                    clickGroupID: clickGroupID,
                    spi: spi
                )

                // The Chromium recipe deliberately posts through
                // both channels: SkyLight reaches Chromium/Catalyst while the public
                // path preserves AppKit compatibility. This is one dispatch policy,
                // not a retry after an observed failure.
                try spi.postToPid(event, pid: target.pid)
                event.postToPid(target.pid)

                let delay = step.delayAfter * InputTiming.skyClickDelayScale
                if delay > 0 {
                    Thread.sleep(forTimeInterval: delay)
                }
            }
        } catch {
            if let focusContext {
                try? spi.endSyntheticTargetFocus(focusContext)
            }
            throw error
        }

        if let focusContext {
            // SkyLight delivery is asynchronous. Keep the target's AppKit
            // synthetic active state long enough for Chromium's renderer hop
            // to consume the final mouse-up before deactivating only the target.
            let rendererSettle = 0.100 * InputTiming.skyClickDelayScale
            if rendererSettle > 0 {
                Thread.sleep(forTimeInterval: rendererSettle)
            }
            try spi.endSyntheticTargetFocus(focusContext)
        }
    }

    /// A click's primer, then a press that travels before it lets go.
    static func drag(target: SkyClickTarget, to end: CGPoint, spi: SkyLightSPI = .shared) throws {
        try requireUsableComputerUseSession()
        guard spi.capability.isAvailable else {
            throw ComputerUseError.message("background drag is unavailable: \(spi.capability.unavailableReason)")
        }

        dispatchLock.lock()
        defer { dispatchLock.unlock() }

        try validate(target: target)
        guard let source = CGEventSource(stateID: .hidSystemState) else {
            throw ComputerUseError.message("Failed to create SkyLight HID event source.")
        }

        let clickGroupID = Int64(DispatchTime.now().uptimeNanoseconds % 1_000_000_000)
        let start = target.screenPoint
        let offset = CGPoint(x: target.windowPoint.x - start.x, y: target.windowPoint.y - start.y)

        let gesture = InputSimulation.dragGestureEventNumber()

        func post(_ type: CGEventType, _ screen: CGPoint, _ window: CGPoint, clickState: Int64, phase: Int64, delta: CGSize? = nil, primer: Bool = false, delay: TimeInterval) throws {
            try requireUsableComputerUseSession()
            guard let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: screen, mouseButton: .left) else {
                throw ComputerUseError.message("Failed to create drag event \(type.rawValue).")
            }
            try stamp(event, target: target, windowPoint: window, clickState: clickState, phase: phase, clickGroupID: clickGroupID, spi: spi)
            if !primer { InputSimulation.applyDragMotionFields(to: event, delta: delta, eventNumber: gesture) }
            // One channel only, unlike a click: a second press would clear what the first selected.
            event.postToPid(target.pid)
            Thread.sleep(forTimeInterval: delay)
        }

        let frontmostPID = NSWorkspace.shared.frontmostApplication?.processIdentifier
        let focusContext = frontmostPID == target.pid ? nil : try spi.beginSyntheticTargetFocus(targetPID: target.pid, targetWindowID: target.windowID)
        defer {
            if let focusContext { try? spi.endSyntheticTargetFocus(focusContext) }
        }

        try computerOperation.check()
        try post(.mouseMoved, start, target.windowPoint, clickState: 0, phase: 2, delay: 0.015)
        try post(.leftMouseDown, primerScreenPoint, primerWindowPoint, clickState: 1, phase: 1, primer: true, delay: 0.001)
        try post(.leftMouseUp, primerScreenPoint, primerWindowPoint, clickState: 1, phase: 2, primer: true, delay: 0.1)
        // Clear the OS drag threshold before motion, or the gesture reads as a click.
        try computerOperation.check()
        try post(.leftMouseDown, start, target.windowPoint, clickState: 1, phase: 3, delay: 0.05)

        var previous = start
        defer {
            try? post(.leftMouseUp, previous, CGPoint(x: previous.x + offset.x, y: previous.y + offset.y), clickState: 1, phase: 3, delay: 0.1)
        }
        let steps = InputSimulation.dragStepCount(from: start, to: end)
        for step in 1...steps {
            try computerOperation.check()
            let progress = CGFloat(step) / CGFloat(steps)
            let point = CGPoint(x: start.x + (end.x - start.x) * progress, y: start.y + (end.y - start.y) * progress)
            let delta = CGSize(width: point.x - previous.x, height: point.y - previous.y)
            try post(.leftMouseDragged, point, CGPoint(x: point.x + offset.x, y: point.y + offset.y), clickState: 1, phase: 3, delta: delta, delay: 0.03)
            previous = point
        }

    }

    private static func validate(target: SkyClickTarget) throws {
        guard
            target.screenPoint.x.isFinite,
            target.screenPoint.y.isFinite,
            target.windowPoint.x.isFinite,
            target.windowPoint.y.isFinite,
            target.windowBounds.width > 0,
            target.windowBounds.height > 0
        else {
            throw ComputerUseError.message("sky_click requires finite target coordinates and window bounds")
        }

        let localBounds = CGRect(origin: .zero, size: target.windowBounds.size)
        guard localBounds.contains(target.windowPoint) else {
            throw ComputerUseError.message("sky_click target is outside the snapshot window bounds")
        }

        if NSRunningApplication(processIdentifier: target.pid)?.isHidden == true {
            throw ComputerUseError.stateUnavailable(
                "sky_click target app is hidden. Unhide it first; sky_click does not change window visibility."
            )
        }
        let windowInfo = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] ?? []
        guard skyClickWindowMatchesTarget(
            windowInfo: windowInfo,
            windowID: target.windowID,
            pid: target.pid
        ) else {
            throw ComputerUseError.stateUnavailable(
                "sky_click target window no longer exists or is no longer owned by the target app. Run get_app_state again."
            )
        }
    }

    private static func stamp(
        _ event: CGEvent,
        target: SkyClickTarget,
        windowPoint: CGPoint,
        clickState: Int64,
        phase: Int64,
        clickGroupID: Int64,
        spi: SkyLightSPI
    ) throws {
        let windowID = Int64(target.windowID)
        try spi.setIntegerField(event, field: EventField.gesturePhase, value: phase)
        try spi.setIntegerField(event, field: EventField.clickState, value: clickState)
        try spi.setIntegerField(event, field: EventField.buttonNumber, value: 0)
        try spi.setIntegerField(event, field: EventField.subtype, value: 3)
        try spi.setIntegerField(event, field: EventField.targetPID, value: Int64(target.pid))
        try spi.setIntegerField(event, field: EventField.windowNumber, value: windowID)
        try spi.setIntegerField(event, field: EventField.clickGroupID, value: clickGroupID)
        try spi.setIntegerField(event, field: EventField.windowUnderPointer, value: windowID)
        try spi.setIntegerField(event, field: EventField.handlingWindowUnderPointer, value: windowID)
        try spi.setWindowLocation(event, point: windowPoint)
    }

}
