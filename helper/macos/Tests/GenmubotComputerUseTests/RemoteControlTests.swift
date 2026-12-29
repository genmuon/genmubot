// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import Carbon.HIToolbox
import CoreGraphics
import Foundation
import XCTest
@testable import GenmubotComputerUse

final class RemoteControlTests: XCTestCase {
    private let unitBounds = CGRect(x: 0, y: 0, width: 100, height: 100)

    override func setUp() {
        super.setUp()
        OwnerScreen.resetInputState(postEvent: { _ in })
    }

    override func tearDown() {
        OwnerScreen.resetInputState(postEvent: { _ in })
        super.tearDown()
    }

    // MARK: - KeyMapping punctuation, aliases & modifiers

    func testPunctuationKeyCodesAndCombosParseCorrectly() throws {
        let cases: [(String, CGKeyCode)] = [
            ("comma", CGKeyCode(kVK_ANSI_Comma)),
            (",", CGKeyCode(kVK_ANSI_Comma)),
            ("period", CGKeyCode(kVK_ANSI_Period)),
            (".", CGKeyCode(kVK_ANSI_Period)),
            ("slash", CGKeyCode(kVK_ANSI_Slash)),
            ("/", CGKeyCode(kVK_ANSI_Slash)),
            ("backslash", CGKeyCode(kVK_ANSI_Backslash)),
            ("\\", CGKeyCode(kVK_ANSI_Backslash)),
            ("minus", CGKeyCode(kVK_ANSI_Minus)),
            ("-", CGKeyCode(kVK_ANSI_Minus)),
            ("equal", CGKeyCode(kVK_ANSI_Equal)),
            ("=", CGKeyCode(kVK_ANSI_Equal)),
            ("leftbracket", CGKeyCode(kVK_ANSI_LeftBracket)),
            ("[", CGKeyCode(kVK_ANSI_LeftBracket)),
            ("rightbracket", CGKeyCode(kVK_ANSI_RightBracket)),
            ("]", CGKeyCode(kVK_ANSI_RightBracket)),
            ("semicolon", CGKeyCode(kVK_ANSI_Semicolon)),
            (";", CGKeyCode(kVK_ANSI_Semicolon)),
            ("quote", CGKeyCode(kVK_ANSI_Quote)),
            ("'", CGKeyCode(kVK_ANSI_Quote)),
            ("grave", CGKeyCode(kVK_ANSI_Grave)),
            ("`", CGKeyCode(kVK_ANSI_Grave)),
        ]
        for (token, expectedCode) in cases {
            let parsed = try KeyPressParser.parse(token)
            XCTAssertEqual(parsed.keyCode, expectedCode, "key '\(token)'")
            XCTAssertTrue(parsed.modifiers.isEmpty, "key '\(token)' should have no modifiers")
        }

        let combos: [(String, CGKeyCode, CGEventFlags)] = [
            ("cmd+,", CGKeyCode(kVK_ANSI_Comma), .maskCommand),
            ("cmd+[", CGKeyCode(kVK_ANSI_LeftBracket), .maskCommand),
            ("cmd+]", CGKeyCode(kVK_ANSI_RightBracket), .maskCommand),
            ("ctrl+/", CGKeyCode(kVK_ANSI_Slash), .maskControl),
            ("cmd+=", CGKeyCode(kVK_ANSI_Equal), .maskCommand),
            ("cmd+-", CGKeyCode(kVK_ANSI_Minus), .maskCommand),
            ("cmd+;", CGKeyCode(kVK_ANSI_Semicolon), .maskCommand),
            ("cmd+'", CGKeyCode(kVK_ANSI_Quote), .maskCommand),
            ("cmd+\\", CGKeyCode(kVK_ANSI_Backslash), .maskCommand),
            ("cmd+.", CGKeyCode(kVK_ANSI_Period), .maskCommand),
            ("cmd+`", CGKeyCode(kVK_ANSI_Grave), .maskCommand),
        ]
        for (combo, expectedCode, expectedFlag) in combos {
            let parsed = try KeyPressParser.parse(combo)
            XCTAssertEqual(parsed.keyCode, expectedCode, "combo '\(combo)'")
            XCTAssertEqual(parsed.modifiers.map(\.flag), [expectedFlag], "combo '\(combo)'")
        }
    }

    func testBackspaceAndDeleteAliasesMatchMacOSKeyCodes() throws {
        XCTAssertEqual(try KeyPressParser.parse("delete").keyCode, 51)
        XCTAssertEqual(try KeyPressParser.parse("backspace").keyCode, 51)
        XCTAssertEqual(try KeyPressParser.parse("del").keyCode, 117)
        XCTAssertEqual(try KeyPressParser.parse("forwarddelete").keyCode, 117)
    }

    func testStandaloneModifiersAndParseModifiersList() throws {
        XCTAssertEqual(try KeyPressParser.parse("cmd").keyCode, CGKeyCode(kVK_Command))
        XCTAssertEqual(try KeyPressParser.parse("shift").keyCode, CGKeyCode(kVK_Shift))
        XCTAssertEqual(try KeyPressParser.parse("option").keyCode, CGKeyCode(kVK_Option))
        XCTAssertEqual(try KeyPressParser.parse("control").keyCode, CGKeyCode(kVK_Control))

        let flags = try KeyPressParser.parseModifiers(["cmd", "shift", "option", "control"])
        XCTAssertTrue(flags.contains(.maskCommand))
        XCTAssertTrue(flags.contains(.maskShift))
        XCTAssertTrue(flags.contains(.maskAlternate))
        XCTAssertTrue(flags.contains(.maskControl))
    }

    // MARK: - Multi-monitor resolution & coordinate mapping

    func testMultiMonitorResolutionAndNegativeOriginCoordinateMapping() throws {
        let displays = [
            OwnerScreen.DisplayInfo(
                id: 100,
                name: "Built-in Retina Display",
                width: 1920,
                height: 1080,
                main: true,
                bounds: CGRect(x: 0, y: 0, width: 1920, height: 1080)
            ),
            OwnerScreen.DisplayInfo(
                id: 200,
                name: "Left External",
                width: 1440,
                height: 900,
                main: false,
                bounds: CGRect(x: -1440, y: 120, width: 1440, height: 900)
            ),
            OwnerScreen.DisplayInfo(
                id: 300,
                name: "Right External",
                width: 2560,
                height: 1440,
                main: false,
                bounds: CGRect(x: 1920, y: -180, width: 2560, height: 1440)
            ),
        ]

        XCTAssertEqual(try OwnerScreen.resolveDisplayID(nil, activeIDs: [100, 200, 300], mainID: 100), 100)
        XCTAssertEqual(try OwnerScreen.resolveDisplayID("main", activeIDs: [100, 200, 300], mainID: 100), 100)
        XCTAssertEqual(try OwnerScreen.resolveDisplayID("200", activeIDs: [100, 200, 300], mainID: 100), 200)
        XCTAssertThrowsError(try OwnerScreen.resolveDisplayID("999", activeIDs: [100, 200, 300], mainID: 100))
        XCTAssertThrowsError(try OwnerScreen.resolveDisplayID("not-a-number", activeIDs: [100, 200, 300], mainID: 100))

        var emitted: [CGEvent] = []
        try OwnerScreen.input(
            ["kind": "move", "x": 0.5, "y": 0.25, "display": "200"],
            session: { GUISession(state: .unlocked) },
            accessibility: { true },
            postEventAccess: { true },
            resolveDisplayBounds: { raw in
                try OwnerScreen.resolveDisplayBounds(raw, displays: displays, mainID: 100)
            },
            postEvent: { emitted.append($0) }
        )
        let event = try XCTUnwrap(emitted.first)
        XCTAssertEqual(event.type, .mouseMoved)
        XCTAssertEqual(event.location.x, -720, accuracy: 0.01)
        XCTAssertEqual(event.location.y, 345, accuracy: 0.01)

        emitted.removeAll()
        try OwnerScreen.input(
            ["kind": "move", "x": 0.5, "y": 0.5, "display": "300"],
            session: { GUISession(state: .unlocked) },
            accessibility: { true },
            postEventAccess: { true },
            resolveDisplayBounds: { raw in
                try OwnerScreen.resolveDisplayBounds(raw, displays: displays, mainID: 100)
            },
            postEvent: { emitted.append($0) }
        )
        let rightEvent = try XCTUnwrap(emitted.first)
        XCTAssertEqual(rightEvent.location.x, 3200, accuracy: 0.01)
        XCTAssertEqual(rightEvent.location.y, 540, accuracy: 0.01)
    }

    func testOwnerStreamOptionsParsesOptionalDisplay() {
        let withDisplay = OwnerStream.Options(["codecs": ["h264"], "display": "200"], maximumFPS: 60)
        XCTAssertEqual(withDisplay.display, "200")
        let withoutDisplay = OwnerStream.Options(["codecs": ["h264"]], maximumFPS: 60)
        XCTAssertNil(withoutDisplay.display)
    }

    // MARK: - Move, mouse_down, mouse_up, middle click, smooth scroll, key_down/key_up

    func testMoveIsSubMillisecondAndTransitionsToDraggedWhileMouseDown() throws {
        var emitted: [CGEvent] = []
        let runInput: ([String: Any]) throws -> Void = { args in
            try OwnerScreen.input(
                args,
                session: { GUISession(state: .unlocked) },
                accessibility: { true },
                postEventAccess: { true },
                displayBounds: { self.unitBounds },
                postEvent: { emitted.append($0) }
            )
        }

        // 50 rapid moves should execute well below 100ms (proving no 10ms sleep per move).
        let start = CFAbsoluteTimeGetCurrent()
        for step in 0..<50 {
            let f = Double(step) / 50.0
            try runInput(["kind": "move", "x": f, "y": f])
        }
        let elapsed = CFAbsoluteTimeGetCurrent() - start
        XCTAssertLessThan(elapsed, 0.25, "move must not sleep between events")
        XCTAssertEqual(emitted.count, 50)
        XCTAssertTrue(emitted.allSatisfy { $0.type == .mouseMoved })

        // Test live drag lifecycle for left, right, and middle buttons.
        for (buttonName, downType, dragType, upType) in [
            ("left", CGEventType.leftMouseDown, CGEventType.leftMouseDragged, CGEventType.leftMouseUp),
            ("right", CGEventType.rightMouseDown, CGEventType.rightMouseDragged, CGEventType.rightMouseUp),
            ("middle", CGEventType.otherMouseDown, CGEventType.otherMouseDragged, CGEventType.otherMouseUp),
        ] {
            emitted.removeAll()
            try runInput([
                "kind": "mouse_down",
                "x": 0.2,
                "y": 0.3,
                "button": buttonName,
                "count": 2,
                "modifiers": ["cmd", "shift"],
            ])
            try runInput(["kind": "move", "x": 0.5, "y": 0.7])
            try runInput(["kind": "mouse_up", "x": 0.5, "y": 0.7, "button": buttonName])
            try runInput(["kind": "move", "x": 0.8, "y": 0.9])

            XCTAssertEqual(emitted.map(\.type), [downType, dragType, upType, .mouseMoved], "button \(buttonName)")
            XCTAssertEqual(emitted[0].getIntegerValueField(.mouseEventClickState), 2)
            XCTAssertTrue(emitted[0].flags.contains(.maskCommand))
            XCTAssertTrue(emitted[0].flags.contains(.maskShift))
            XCTAssertEqual(emitted[1].getIntegerValueField(.mouseEventDeltaX), 30)
            XCTAssertEqual(emitted[1].getIntegerValueField(.mouseEventDeltaY), 40)
            XCTAssertTrue(emitted[1].flags.contains(.maskCommand))
            XCTAssertTrue(emitted[2].flags.contains(.maskCommand))
        }
    }

    func testMiddleClickAndModifierClick() throws {
        var emitted: [CGEvent] = []
        try OwnerScreen.input(
            ["kind": "click", "x": 0.5, "y": 0.5, "button": "middle", "modifiers": ["option"]],
            session: { GUISession(state: .unlocked) },
            accessibility: { true },
            postEventAccess: { true },
            displayBounds: { self.unitBounds },
            postEvent: { emitted.append($0) }
        )
        XCTAssertEqual(emitted.map(\.type), [.mouseMoved, .otherMouseDown, .otherMouseUp])
        XCTAssertEqual(emitted[1].getIntegerValueField(.mouseEventButtonNumber), Int64(CGMouseButton.center.rawValue))
        XCTAssertTrue(emitted[1].flags.contains(.maskAlternate))
        XCTAssertTrue(emitted[2].flags.contains(.maskAlternate))
    }

    func testSmoothPixelScrollAndModifiers() throws {
        var emitted: [CGEvent] = []
        try OwnerScreen.input(
            ["kind": "scroll", "x": 0.5, "y": 0.5, "dx": -30, "dy": 60.25, "smooth": true, "modifiers": ["cmd"]],
            session: { GUISession(state: .unlocked) },
            accessibility: { true },
            postEventAccess: { true },
            displayBounds: { self.unitBounds },
            postEvent: { emitted.append($0) }
        )
        XCTAssertEqual(emitted.map(\.type), [.mouseMoved, .scrollWheel])
        let scroll = emitted[1]
        XCTAssertEqual(scroll.getIntegerValueField(.scrollWheelEventIsContinuous), 1)
        XCTAssertEqual(scroll.getIntegerValueField(.scrollWheelEventPointDeltaAxis1), 241)
        XCTAssertEqual(scroll.getIntegerValueField(.scrollWheelEventPointDeltaAxis2), -120)
        XCTAssertTrue(scroll.flags.contains(.maskCommand))

        // Coarse line scroll still enforces 100-line bound and non-continuous mode.
        emitted.removeAll()
        try OwnerScreen.input(
            ["kind": "scroll", "x": 0.5, "y": 0.5, "dx": 1, "dy": -3],
            session: { GUISession(state: .unlocked) },
            accessibility: { true },
            postEventAccess: { true },
            displayBounds: { self.unitBounds },
            postEvent: { emitted.append($0) }
        )
        XCTAssertEqual(emitted[1].getIntegerValueField(.scrollWheelEventIsContinuous), 0)
        XCTAssertThrowsError(try OwnerScreen.input(
            ["kind": "scroll", "x": 0.5, "y": 0.5, "dx": 0, "dy": 150],
            session: { GUISession(state: .unlocked) },
            accessibility: { true },
            postEventAccess: { true },
            displayBounds: { self.unitBounds },
            postEvent: { _ in }
        ))
    }

    func testKeyDownAndKeyUpTrackHeldModifiers() throws {
        var emitted: [CGEvent] = []
        let runInput: ([String: Any]) throws -> Void = { args in
            try OwnerScreen.input(
                args,
                session: { GUISession(state: .unlocked) },
                accessibility: { true },
                postEventAccess: { true },
                displayBounds: { self.unitBounds },
                postEvent: { emitted.append($0) }
            )
        }

        try runInput(["kind": "key_down", "key": "cmd"])
        try runInput(["kind": "key_down", "key": ","])
        try runInput(["kind": "key_up", "key": ","])
        try runInput(["kind": "key_up", "key": "cmd"])

        // CoreGraphics emits .flagsChanged for modifier virtual keys (kVK_Command) and .keyDown/.keyUp for regular keys.
        XCTAssertEqual(emitted.map(\.type), [.flagsChanged, .keyDown, .keyUp, .flagsChanged])
        XCTAssertEqual(emitted.map { $0.getIntegerValueField(.keyboardEventKeycode) }, [
            Int64(kVK_Command),
            Int64(kVK_ANSI_Comma),
            Int64(kVK_ANSI_Comma),
            Int64(kVK_Command),
        ])
        XCTAssertTrue(emitted[0].flags.contains(.maskCommand))
        XCTAssertTrue(emitted[1].flags.contains(.maskCommand))
        XCTAssertTrue(emitted[2].flags.contains(.maskCommand))
        XCTAssertFalse(emitted[3].flags.contains(.maskCommand))
    }

    func testResetInputStateSynthesizesUpEventsForHeldButtonsAndKeys() throws {
        var emitted: [CGEvent] = []
        let runInput: ([String: Any]) throws -> Void = { args in
            try OwnerScreen.input(
                args,
                session: { GUISession(state: .unlocked) },
                accessibility: { true },
                postEventAccess: { true },
                displayBounds: { self.unitBounds },
                postEvent: { emitted.append($0) }
            )
        }

        // Hold two mouse buttons, move to a new position, and hold a modifier + regular key.
        try runInput(["kind": "mouse_down", "x": 0.2, "y": 0.3, "button": "left"])
        try runInput(["kind": "mouse_down", "x": 0.4, "y": 0.5, "button": "right"])
        try runInput(["kind": "move", "x": 0.6, "y": 0.7])
        try runInput(["kind": "key_down", "key": "cmd"])
        try runInput(["kind": "key_down", "key": "a"])

        emitted.removeAll()
        OwnerScreen.resetInputState(postEvent: { emitted.append($0) })

        // Held mouse buttons release in LIFO order at the last moved point, followed by non-modifier key then modifier key, all with cleared flags.
        XCTAssertEqual(emitted.map(\.type), [.rightMouseUp, .leftMouseUp, .keyUp, .flagsChanged])
        XCTAssertEqual(emitted[0].location.x, 60, accuracy: 0.01)
        XCTAssertEqual(emitted[0].location.y, 70, accuracy: 0.01)
        XCTAssertEqual(emitted[1].location.x, 60, accuracy: 0.01)
        XCTAssertEqual(emitted[1].location.y, 70, accuracy: 0.01)
        XCTAssertEqual(emitted[2].getIntegerValueField(.keyboardEventKeycode), Int64(kVK_ANSI_A))
        XCTAssertEqual(emitted[3].getIntegerValueField(.keyboardEventKeycode), Int64(kVK_Command))
        for event in emitted {
            XCTAssertFalse(event.flags.contains(.maskCommand))
            XCTAssertFalse(event.flags.contains(.maskShift))
        }

        // Calling resetInputState again is a no-op and subsequent move is a plain mouseMoved with cleared modifiers.
        emitted.removeAll()
        OwnerScreen.resetInputState(postEvent: { emitted.append($0) })
        XCTAssertTrue(emitted.isEmpty)

        try runInput(["kind": "move", "x": 0.1, "y": 0.2])
        XCTAssertEqual(emitted.map(\.type), [.mouseMoved])
        XCTAssertFalse(emitted[0].flags.contains(.maskCommand))
    }

    func testClickAndDragReleaseStaleHeldButtonsFirst() throws {
        var emitted: [CGEvent] = []
        let runInput: ([String: Any]) throws -> Void = { args in
            try OwnerScreen.input(
                args,
                session: { GUISession(state: .unlocked) },
                accessibility: { true },
                postEventAccess: { true },
                displayBounds: { self.unitBounds },
                postEvent: { emitted.append($0) }
            )
        }

        // Stale mouse_down before click must synthesize up at lastPoint before click starts.
        try runInput(["kind": "mouse_down", "x": 0.2, "y": 0.3, "button": "right"])
        emitted.removeAll()
        try runInput(["kind": "click", "x": 0.5, "y": 0.5, "button": "left"])
        XCTAssertEqual(emitted.map(\.type), [.rightMouseUp, .mouseMoved, .leftMouseDown, .leftMouseUp])
        XCTAssertEqual(emitted[0].location.x, 20, accuracy: 0.01)
        XCTAssertEqual(emitted[0].location.y, 30, accuracy: 0.01)

        // Stale mouse_down before drag must synthesize up at lastPoint before drag starts.
        try runInput(["kind": "mouse_down", "x": 0.1, "y": 0.2, "button": "middle"])
        emitted.removeAll()
        try runInput(["kind": "drag", "x": 0.2, "y": 0.2, "to_x": 0.3, "to_y": 0.3])
        XCTAssertEqual(emitted.first?.type, .otherMouseUp)
        XCTAssertEqual(emitted[0].location.x, 10, accuracy: 0.01)
        XCTAssertEqual(emitted[0].location.y, 20, accuracy: 0.01)
        XCTAssertEqual(emitted[1].type, .mouseMoved)
        XCTAssertEqual(emitted[2].type, .leftMouseDown)
        XCTAssertEqual(emitted.last?.type, .leftMouseUp)
    }

    // MARK: - Clipboard security filtering & size bounds

    func testClipboardReadWriteAndSensitiveTypeFiltering() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }

        let writeReply = try OwnerClipboard.handle(
            ["action": "write", "text": "hello remote"],
            pasteboard: board,
            session: { GUISession(state: .unlocked) }
        )
        XCTAssertEqual(writeReply["ok"] as? Bool, true)
        let writeCount = try XCTUnwrap(writeReply["change_count"] as? Int)

        let readReply = try OwnerClipboard.handle(
            ["action": "read"],
            pasteboard: board,
            session: { GUISession(state: .unlocked) }
        )
        XCTAssertEqual(readReply["ok"] as? Bool, true)
        XCTAssertEqual(readReply["text"] as? String, "hello remote")
        XCTAssertEqual(readReply["change_count"] as? Int, writeCount)
        XCTAssertNil(readReply["skipped"])

        // Every password-manager sensitive pasteboard marker must be skipped with empty text.
        for marker in [
            "org.nspasteboard.TransientType",
            "org.nspasteboard.ConcealedType",
            "org.nspasteboard.AutoGeneratedType",
        ] {
            board.clearContents()
            let item = NSPasteboardItem()
            item.setString("super-secret-password", forType: .string)
            item.setData(Data(), forType: NSPasteboard.PasteboardType(marker))
            XCTAssertTrue(board.writeObjects([item]))

            let skipped = try OwnerClipboard.handle(
                ["action": "read"],
                pasteboard: board,
                session: { GUISession(state: .unlocked) }
            )
            XCTAssertEqual(skipped["ok"] as? Bool, true, marker)
            XCTAssertEqual(skipped["text"] as? String, "", marker)
            XCTAssertEqual(skipped["skipped"] as? Bool, true, marker)
        }

        // 1 MiB write limit enforced; exact 1 MiB allowed.
        let exactLimit = String(repeating: "a", count: OwnerClipboard.maxBytes)
        XCTAssertNoThrow(try OwnerClipboard.handle(
            ["action": "write", "text": exactLimit],
            pasteboard: board,
            session: { GUISession(state: .unlocked) }
        ))
        let overLimit = exactLimit + "b"
        XCTAssertThrowsError(try OwnerClipboard.handle(
            ["action": "write", "text": overLimit],
            pasteboard: board,
            session: { GUISession(state: .unlocked) }
        ))

        // Locked session rejects clipboard access.
        XCTAssertThrowsError(try OwnerClipboard.handle(
            ["action": "read"],
            pasteboard: board,
            session: { GUISession(state: .locked) }
        )) { error in
            guard case ComputerUseError.stateUnavailable = error else {
                return XCTFail("Expected stateUnavailable, got \(error)")
            }
        }
    }

    // MARK: - Power op dispatch

    func testPowerOpDispatchesWakeAndLockAndRejectsUnknownAction() throws {
        var woke = 0
        var locked = 0
        let wakeReply = try OwnerPower.handle(["action": "wake"], wake: { woke += 1 }, lock: { locked += 1 })
        XCTAssertEqual(wakeReply["ok"] as? Bool, true)
        XCTAssertEqual(woke, 1)
        XCTAssertEqual(locked, 0)

        var events: [String] = []
        let lockReply = try OwnerPower.handle(
            ["action": "lock"],
            wake: { woke += 1 },
            lock: {
                locked += 1
                events.append("lock")
            },
            resetInput: { events.append("reset") }
        )
        XCTAssertEqual(lockReply["ok"] as? Bool, true)
        XCTAssertEqual(woke, 1)
        XCTAssertEqual(locked, 1)
        XCTAssertEqual(events, ["reset", "lock"])

        XCTAssertThrowsError(try OwnerPower.handle(["action": "reboot"], wake: {}, lock: {}))
    }
}
