// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import Carbon.HIToolbox
import CoreGraphics
import Foundation
import ScreenCaptureKit

/// The owner looking at and using this Mac from another of their devices: any active
/// display with the pointer in it, and ordinary system-wide input. Bots never come this way;
/// the server sends input here only while the owner holds control.
enum OwnerScreen {
    struct DisplayInfo: Equatable, Sendable {
        let id: CGDirectDisplayID
        let name: String
        let width: Int
        let height: Int
        let main: Bool
        let bounds: CGRect

        var dictionary: [String: Any] {
            [
                "id": String(id),
                "name": name,
                "width": width,
                "height": height,
                "main": main,
            ]
        }
    }

    private struct ActiveDrag {
        let button: MouseButtonKind
        var lastPoint: CGPoint
        let gesture: Int64?
        let clickCount: Int
        let modifiers: CGEventFlags
    }

    private final class InputState: @unchecked Sendable {
        private let lock = NSLock()
        private var buttons: [ActiveDrag] = []
        private var keys: [CGKeyCode] = []

        var activeDrag: ActiveDrag? {
            lock.lock()
            defer { lock.unlock() }
            return buttons.last
        }

        var heldModifiers: CGEventFlags {
            lock.lock()
            defer { lock.unlock() }
            return keys.reduce(into: CGEventFlags()) { flags, code in
                if let flag = KeyPressParser.modifierFlag(for: code) {
                    flags.insert(flag)
                }
            }
        }

        func heldButton(_ button: MouseButtonKind) -> ActiveDrag? {
            lock.lock()
            defer { lock.unlock() }
            return buttons.first { $0.button == button }
        }

        func heldButtonsSnapshot() -> [ActiveDrag] {
            lock.lock()
            defer { lock.unlock() }
            return buttons
        }

        func setButtonDown(_ value: ActiveDrag) {
            lock.lock()
            buttons.removeAll { $0.button == value.button }
            buttons.append(value)
            lock.unlock()
        }

        func updateLastPoint(_ point: CGPoint) {
            lock.lock()
            for index in buttons.indices {
                buttons[index].lastPoint = point
            }
            lock.unlock()
        }

        func removeButton(_ button: MouseButtonKind) {
            lock.lock()
            buttons.removeAll { $0.button == button }
            lock.unlock()
        }

        func setKey(_ keyCode: CGKeyCode, down: Bool) {
            lock.lock()
            if down {
                if !keys.contains(keyCode) {
                    keys.append(keyCode)
                }
            } else {
                keys.removeAll { $0 == keyCode }
            }
            lock.unlock()
        }

        func takeAll() -> (buttons: [ActiveDrag], keys: [CGKeyCode]) {
            lock.lock()
            defer { lock.unlock() }
            let result = (buttons, keys)
            buttons.removeAll()
            keys.removeAll()
            return result
        }
    }

    private static let inputState = InputState()

    /// Releases any held mouse buttons and keys with synthetic up events (clearing flags)
    /// and zeroes tracked input state (for example on control release, lock, or shutdown).
    static func resetInputState(
        postEvent: (CGEvent) -> Void = { $0.post(tap: .cghidEventTap) }
    ) {
        let (buttons, keys) = inputState.takeAll()
        for drag in buttons.reversed() {
            guard let event = CGEvent(
                mouseEventSource: nil,
                mouseType: drag.button.upEvent,
                mouseCursorPosition: drag.lastPoint,
                mouseButton: drag.button.cgButton
            ) else {
                continue
            }
            event.setIntegerValueField(.mouseEventClickState, value: Int64(drag.clickCount))
            InputSimulation.applyDragMotionFields(to: event, delta: nil, eventNumber: drag.gesture)
            event.flags = []
            postEvent(event)
        }
        let nonModifiers = keys.filter { KeyPressParser.modifierFlag(for: $0) == nil }
        let modifiers = keys.filter { KeyPressParser.modifierFlag(for: $0) != nil }
        for keyCode in nonModifiers.reversed() + modifiers.reversed() {
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: keyCode, keyDown: false) else {
                continue
            }
            event.flags = []
            postEvent(event)
        }
    }

    /// Larger than what a bot is shown: text has to stay readable on a phone.
    private static let picture = ImageCaptureConfig(jpegQuality: 0.6, maxDimension: 1600)

    private static func activeDisplayIDs() -> [CGDirectDisplayID] {
        var count: UInt32 = 0
        guard CGGetActiveDisplayList(0, nil, &count) == .success, count > 0 else {
            return []
        }
        var ids = [CGDirectDisplayID](repeating: 0, count: Int(count))
        guard CGGetActiveDisplayList(count, &ids, &count) == .success else {
            return []
        }
        return Array(ids.prefix(Int(count)))
    }

    private static func screenNamesByDisplayID() -> [CGDirectDisplayID: String] {
        let collect: () -> [CGDirectDisplayID: String] = {
            Dictionary(
                NSScreen.screens.compactMap { screen in
                    guard let number = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber else {
                        return nil
                    }
                    return (CGDirectDisplayID(number.uint32Value), screen.localizedName)
                },
                uniquingKeysWith: { first, _ in first }
            )
        }
        return Thread.isMainThread ? collect() : DispatchQueue.main.sync(execute: collect)
    }

    static func activeDisplays() -> [DisplayInfo] {
        let ids = activeDisplayIDs()
        let mainID = CGMainDisplayID()
        let screenNames = screenNamesByDisplayID()
        return ids.enumerated().map { index, displayID in
            let bounds = CGDisplayBounds(displayID)
            let width = max(1, Int(bounds.width.rounded()))
            let height = max(1, Int(bounds.height.rounded()))
            let name = screenNames[displayID] ?? (displayID == mainID ? "Main Display" : "Display \(index + 1)")
            return DisplayInfo(
                id: displayID,
                name: name,
                width: width,
                height: height,
                main: displayID == mainID,
                bounds: bounds
            )
        }
    }

    static func parseDisplayArgument(_ raw: Any?) throws -> String? {
        guard let raw, !(raw is NSNull) else { return nil }
        guard let string = raw as? String else {
            throw ComputerUseError.invalidArguments("display must be a string")
        }
        let trimmed = string.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    static func resolveDisplayID(
        _ raw: Any?,
        activeIDs: [CGDirectDisplayID],
        mainID: CGDirectDisplayID = CGMainDisplayID()
    ) throws -> CGDirectDisplayID {
        guard let requested = try parseDisplayArgument(raw), requested != "main" else {
            return mainID
        }
        guard let parsed = CGDirectDisplayID(requested) else {
            throw ComputerUseError.invalidArguments("invalid display id '\(requested)'")
        }
        guard activeIDs.contains(parsed) else {
            throw ComputerUseError.invalidArguments("unknown display '\(requested)'")
        }
        return parsed
    }

    static func resolveDisplayBounds(
        _ raw: Any?,
        displays: [DisplayInfo]? = nil,
        mainID: CGDirectDisplayID = CGMainDisplayID()
    ) throws -> CGRect {
        if let displays {
            let targetID = try resolveDisplayID(raw, activeIDs: displays.map(\.id), mainID: mainID)
            guard let matched = displays.first(where: { $0.id == targetID }) else {
                throw ComputerUseError.invalidArguments("unknown display '\(targetID)'")
            }
            return matched.bounds
        }
        guard let requested = try parseDisplayArgument(raw), requested != "main" else {
            return CGDisplayBounds(mainID)
        }
        let targetID = try resolveDisplayID(requested, activeIDs: activeDisplayIDs(), mainID: mainID)
        return CGDisplayBounds(targetID)
    }

    static func capture(
        display requestedDisplay: Any? = nil,
        session: @escaping () -> GUISession = GUISession.current,
        image: (@Sendable () async throws -> CGImage)? = nil
    ) -> ToolCallResult {
        do {
            try requireUsableComputerUseSession(session())
            let displayIDString = try parseDisplayArgument(requestedDisplay)
            let limit = picture.maxDimension ?? 1600
            let image: CGImage = try BlockingAsyncBridge.run(timeout: picture.captureTimeout) {
                try requireUsableComputerUseSession(session())
                if let image { return try await image() }
                let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
                try requireUsableComputerUseSession(session())
                let targetID = try resolveDisplayID(
                    displayIDString,
                    activeIDs: content.displays.map(\.displayID),
                    mainID: CGMainDisplayID()
                )
                guard let display = content.displays.first(where: { $0.displayID == targetID }) else {
                    throw ComputerUseError.message("No display to capture.")
                }
                let scale = min(2, limit / CGFloat(max(display.width, display.height)))
                let configuration = SCStreamConfiguration()
                configuration.width = max(1, Int(CGFloat(display.width) * scale))
                configuration.height = max(1, Int(CGFloat(display.height) * scale))
                configuration.showsCursor = true
                return try await SCScreenshotManager.captureImage(
                    contentFilter: SCContentFilter(display: display, excludingWindows: []),
                    configuration: configuration
                )
            }
            try requireUsableComputerUseSession(session())
            let encoded = encodeScreenshot(for: image, config: picture)
            guard let data = encoded.data else {
                return .text(encoded.note ?? "The screen could not be captured.", isError: true)
            }
            try requireUsableComputerUseSession(session())
            return ToolCallResult(content: [.screenshotImage(data)])
        } catch {
            return .text(error.localizedDescription, isError: true)
        }
    }

    /// Positions are fractions of the selected display (defaulting to the main display), so they
    /// hold at whatever size the picture was shown.
    static func input(
        _ arguments: [String: Any],
        session: () -> GUISession = GUISession.current,
        accessibility: () -> Bool = { AXIsProcessTrusted() },
        postEventAccess: () -> Bool = { CGPreflightPostEventAccess() },
        displayBounds: () -> CGRect,
        postEvent: (CGEvent) -> Void = { $0.post(tap: .cghidEventTap) }
    ) throws {
        try input(
            arguments,
            session: session,
            accessibility: accessibility,
            postEventAccess: postEventAccess,
            resolveDisplayBounds: { _ in displayBounds() },
            postEvent: postEvent
        )
    }

    static func input(
        _ arguments: [String: Any],
        session: () -> GUISession = GUISession.current,
        accessibility: () -> Bool = { AXIsProcessTrusted() },
        postEventAccess: () -> Bool = { CGPreflightPostEventAccess() },
        resolveDisplayBounds: (Any?) throws -> CGRect = { try OwnerScreen.resolveDisplayBounds($0) },
        postEvent: (CGEvent) -> Void = { $0.post(tap: .cghidEventTap) }
    ) throws {
        func requireInputPermissions() throws {
            guard accessibility() else {
                throw ComputerUseError.permissionDenied("Accessibility permission is required. Allow Genmubot Computer Use in System Settings.")
            }
            guard postEventAccess() else {
                throw ComputerUseError.permissionDenied("Permission to post keyboard and mouse events is required. Allow Genmubot Computer Use in System Settings.")
            }
        }
        try requireUsableComputerUseSession(session())
        try requireInputPermissions()

        var cachedScreen: CGRect?
        func screenBounds() throws -> CGRect {
            if let cachedScreen { return cachedScreen }
            let resolved = try resolveDisplayBounds(arguments["display"])
            cachedScreen = resolved
            return resolved
        }

        func post(_ event: CGEvent) throws {
            try requireUsableComputerUseSession(session())
            try requireInputPermissions()
            postEvent(event)
        }
        func key(_ code: CGKeyCode, _ dress: (CGEvent) -> Void = { _ in }) throws {
            for down in [true, false] {
                guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
                    throw ComputerUseError.message("Failed to create keyboard event.")
                }
                dress(event)
                try post(event)
            }
            Thread.sleep(forTimeInterval: 0.01)
        }
        func number(_ key: String) throws -> Double {
            guard let value = arguments[key] as? NSNumber, CFGetTypeID(value) != CFBooleanGetTypeID(),
                  value.doubleValue.isFinite else {
                throw ComputerUseError.invalidArguments("\(key) must be a number")
            }
            return value.doubleValue
        }
        func optionalBool(_ key: String) throws -> Bool {
            guard let raw = arguments[key], !(raw is NSNull) else { return false }
            guard let value = raw as? NSNumber, CFGetTypeID(value) == CFBooleanGetTypeID() else {
                throw ComputerUseError.invalidArguments("\(key) must be a boolean")
            }
            return value.boolValue
        }
        func parseButton(default fallback: MouseButtonKind = .left) throws -> MouseButtonKind {
            if let raw = arguments["button"], !(raw is NSNull) {
                guard let name = raw as? String, let button = MouseButtonKind(rawValue: name.lowercased()) else {
                    throw ComputerUseError.invalidArguments("button must be left, right, or middle")
                }
                return button
            }
            if try optionalBool("right") {
                return .right
            }
            return fallback
        }
        func parseCount(default fallback: Int = 1) throws -> Int {
            guard let raw = arguments["count"], !(raw is NSNull) else { return fallback }
            guard let value = raw as? NSNumber, CFGetTypeID(value) != CFBooleanGetTypeID(),
                  value.doubleValue.isFinite else {
                throw ComputerUseError.invalidArguments("count must be a number")
            }
            let count = Int(value.doubleValue)
            guard (1...3).contains(count) else {
                throw ComputerUseError.invalidArguments("count must be 1, 2 or 3")
            }
            return count
        }
        func parseOptionalModifiers() throws -> CGEventFlags? {
            guard let raw = arguments["modifiers"], !(raw is NSNull) else { return nil }
            guard let tokens = raw as? [String] else {
                throw ComputerUseError.invalidArguments("modifiers must be an array of strings")
            }
            return try KeyPressParser.parseModifiers(tokens)
        }
        func point(_ x: String, _ y: String) throws -> CGPoint {
            let screen = try screenBounds()
            let (fx, fy) = (try number(x), try number(y))
            guard (0...1).contains(fx), (0...1).contains(fy) else {
                throw ComputerUseError.invalidArguments("\(x) and \(y) must be between 0 and 1")
            }
            return CGPoint(x: screen.minX + fx * screen.width, y: screen.minY + fy * screen.height)
        }

        func releaseHeldMouseButtons() throws {
            for drag in inputState.heldButtonsSnapshot().reversed() {
                try mouse(
                    drag.button.upEvent,
                    drag.lastPoint,
                    drag.button,
                    click: drag.clickCount,
                    gesture: drag.gesture,
                    flags: inputState.heldModifiers,
                    sleep: false,
                    postEvent: post
                )
                inputState.removeButton(drag.button)
            }
        }

        switch arguments["kind"] as? String {
        case "move":
            let at = try point("x", "y")
            let heldModifiers = inputState.heldModifiers
            if let drag = inputState.activeDrag {
                let delta = CGSize(width: at.x - drag.lastPoint.x, height: at.y - drag.lastPoint.y)
                let flags = drag.modifiers.union(heldModifiers)
                try mouse(
                    drag.button.dragEvent, at, drag.button,
                    click: drag.clickCount, delta: delta, gesture: drag.gesture,
                    flags: flags, sleep: false, postEvent: post
                )
                inputState.updateLastPoint(at)
            } else {
                try mouse(.mouseMoved, at, .left, flags: heldModifiers, sleep: false, postEvent: post)
            }
        case "mouse_down":
            let at = try point("x", "y")
            let button = try parseButton()
            let count = try parseCount()
            let explicitModifiers = try parseOptionalModifiers() ?? []
            let flags = explicitModifiers.union(inputState.heldModifiers)
            let gesture = InputSimulation.dragGestureEventNumber()
            try mouse(
                button.downEvent, at, button,
                click: count, gesture: gesture,
                flags: flags, sleep: false, postEvent: post
            )
            inputState.setButtonDown(ActiveDrag(
                button: button,
                lastPoint: at,
                gesture: gesture,
                clickCount: count,
                modifiers: flags
            ))
        case "mouse_up":
            let at = try point("x", "y")
            let fallbackDrag = inputState.activeDrag
            let button = try parseButton(default: fallbackDrag?.button ?? .left)
            let drag = inputState.heldButton(button)
            let count = try parseCount(default: drag?.clickCount ?? 1)
            let explicitModifiers = try parseOptionalModifiers()
            let flags = (explicitModifiers ?? drag?.modifiers ?? []).union(inputState.heldModifiers)
            let gesture = drag?.gesture
            try mouse(
                button.upEvent, at, button,
                click: count, gesture: gesture,
                flags: flags, sleep: false, postEvent: post
            )
            inputState.removeButton(button)
        case "click":
            let at = try point("x", "y")
            let button = try parseButton()
            // Each press arrives on its own; `count` says which of a double or triple click it is.
            let count = try parseCount()
            let flags = (try parseOptionalModifiers() ?? []).union(inputState.heldModifiers)
            try releaseHeldMouseButtons()
            try mouse(.mouseMoved, at, button, postEvent: post)
            try mouse(button.downEvent, at, button, click: count, flags: flags, postEvent: post)
            try mouse(button.upEvent, at, button, click: count, flags: flags, postEvent: post)
        case "drag":
            let (start, end) = (try point("x", "y"), try point("to_x", "to_y"))
            try releaseHeldMouseButtons()
            let gesture = InputSimulation.dragGestureEventNumber()
            try mouse(.mouseMoved, start, .left, postEvent: post)
            try mouse(.leftMouseDown, start, .left, gesture: gesture, postEvent: post)
            var current = start
            defer { try? mouse(.leftMouseUp, current, .left, gesture: gesture, postEvent: post) }
            let steps = InputSimulation.dragStepCount(from: start, to: end)
            for step in 1...steps {
                let progress = CGFloat(step) / CGFloat(steps)
                let next = CGPoint(x: start.x + (end.x - start.x) * progress, y: start.y + (end.y - start.y) * progress)
                try mouse(.leftMouseDragged, next, .left, delta: CGSize(width: next.x - current.x, height: next.y - current.y), gesture: gesture, postEvent: post)
                current = next
            }
        case "scroll":
            let at = try point("x", "y")
            let smooth = try optionalBool("smooth")
            let flags = (try parseOptionalModifiers() ?? []).union(inputState.heldModifiers)
            let (dx, dy) = (try number("dx"), try number("dy"))
            let limit: Double = smooth ? 10_000 : 100
            let units: CGScrollEventUnit = smooth ? .pixel : .line
            // The viewer sends a smooth scroll in steps of four points.
            let wheel1 = Int32(smooth ? (dy * 4).rounded() : dy)
            let wheel2 = Int32(smooth ? (dx * 4).rounded() : dx)
            guard abs(dx) <= limit, abs(dy) <= limit,
                  let event = CGEvent(scrollWheelEvent2Source: nil, units: units, wheelCount: 2, wheel1: wheel1, wheel2: wheel2, wheel3: 0) else {
                throw ComputerUseError.invalidArguments(smooth ? "dx and dy must be within 10000 pixels" : "dx and dy must be within 100 lines")
            }
            if !flags.isEmpty {
                event.flags = flags
            }
            try mouse(.mouseMoved, at, .left, sleep: !smooth, postEvent: post)
            try post(event)
        case "text":
            guard let text = arguments["text"] as? String, !text.isEmpty else {
                throw ComputerUseError.missingArgument("text")
            }
            // A line break goes as the Return key: an app handed text that starts with one takes
            // the key and drops the rest of that event.
            let lines = text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline)
            for (index, line) in lines.enumerated() {
                if index > 0 { try key(CGKeyCode(kVK_Return)) }
                for var chunk in InputSimulation.keyboardUnicodeChunks(for: String(line)) {
                    try key(0) { $0.keyboardSetUnicodeString(stringLength: chunk.count, unicodeString: &chunk) }
                }
            }
        case "key":
            let parsed = try KeyPressParser.parse(arguments["key"] as? String ?? "")
            let flags = parsed.modifiers.reduce(into: CGEventFlags()) { $0.insert($1.flag) }
            try key(parsed.keyCode) { $0.flags = flags }
        case "key_down", "key_up":
            let isDown = (arguments["kind"] as? String) == "key_down"
            let parsed = try KeyPressParser.parse(arguments["key"] as? String ?? "")
            let parsedFlags = parsed.modifiers.reduce(into: CGEventFlags()) { $0.insert($1.flag) }
            var effectiveFlags = inputState.heldModifiers.union(parsedFlags)
            if let selfFlag = KeyPressParser.modifierFlag(for: parsed.keyCode) {
                if isDown {
                    effectiveFlags.insert(selfFlag)
                } else {
                    effectiveFlags.remove(selfFlag)
                }
            }
            guard let event = CGEvent(keyboardEventSource: nil, virtualKey: parsed.keyCode, keyDown: isDown) else {
                throw ComputerUseError.message("Failed to create keyboard event.")
            }
            event.flags = effectiveFlags
            try post(event)
            inputState.setKey(parsed.keyCode, down: isDown)
        default:
            throw ComputerUseError.invalidArguments("unknown kind of input")
        }
    }

    private static func mouse(
        _ type: CGEventType, _ at: CGPoint, _ button: MouseButtonKind,
        click: Int = 1, delta: CGSize? = nil, gesture: Int64? = nil,
        flags: CGEventFlags = [], sleep: Bool = true,
        postEvent: (CGEvent) throws -> Void
    ) throws {
        guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: at, mouseButton: button.cgButton) else {
            throw ComputerUseError.message("Failed to create mouse event.")
        }
        event.setIntegerValueField(.mouseEventClickState, value: Int64(click))
        InputSimulation.applyDragMotionFields(to: event, delta: delta, eventNumber: gesture)
        if !flags.isEmpty {
            event.flags = flags
        }
        try postEvent(event)
        if sleep {
            Thread.sleep(forTimeInterval: 0.01)
        }
    }
}
