// SPDX-License-Identifier: AGPL-3.0-only
import CoreGraphics
import Foundation
import XCTest
@testable import GenmubotComputerUse

final class OwnerScreenTests: XCTestCase {
    private let bounds = CGRect(x: 0, y: 0, width: 100, height: 100)
    private let inputs: [[String: Any]] = [
        ["kind": "click", "x": 0.5, "y": 0.5],
        ["kind": "drag", "x": 0.1, "y": 0.1, "to_x": 0.2, "to_y": 0.2],
        ["kind": "scroll", "x": 0.5, "y": 0.5, "dx": 1, "dy": 2],
        ["kind": "text", "text": "synthetic"],
        ["kind": "key", "key": "enter"],
    ]

    private func image() throws -> CGImage {
        let context = try XCTUnwrap(CGContext(
            data: nil, width: 16, height: 16, bitsPerComponent: 8, bytesPerRow: 64,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
        ))
        return try XCTUnwrap(context.makeImage())
    }

    private func rejected(_ body: () throws -> Void) {
        XCTAssertThrowsError(try body()) { error in
            guard case ComputerUseError.stateUnavailable = error else {
                return XCTFail("Expected session rejection, got \(error)")
            }
        }
    }

    func testSessionRulesRejectLockedSwitchedAndMissingGUI() {
        let valid: [String: Any] = [
            kCGSessionOnConsoleKey as String: true,
            kCGSessionLoginDoneKey as String: true,
            kCGSessionUserIDKey as String: 501,
            "kCGSSessionAuditIDKey": 7,
        ]
        XCTAssertNoThrow(try requireUsableComputerUseSession(
            GUISession.from(dictionary: valid, effectiveUserID: 501, securitySessionID: 7)
        ))
        for (key, value) in [
            ("CGSSessionScreenIsLocked", true as Any),
            ("CGSSessionScreenIsLocked", "unknown" as Any),
            (kCGSessionOnConsoleKey as String, false as Any),
            (kCGSessionLoginDoneKey as String, false as Any),
            (kCGSessionUserIDKey as String, 502 as Any),
            ("kCGSSessionAuditIDKey", 8 as Any),
        ] {
            var dictionary = valid
            dictionary[key] = value
            rejected { try requireUsableComputerUseSession(
                GUISession.from(dictionary: dictionary, effectiveUserID: 501, securitySessionID: 7)
            ) }
        }
        rejected { try requireUsableComputerUseSession(
            GUISession.from(dictionary: nil, effectiveUserID: 501, securitySessionID: 7)
        ) }
        rejected { try requireUsableComputerUseSession(
            GUISession.from(dictionary: valid, effectiveUserID: 501, securitySessionID: nil)
        ) }
    }

    func testCaptureRejectsBeforeCallingImageProvider() throws {
        let image = try image()
        for state in [GUISession.State.locked, .unavailable] {
            let result = OwnerScreen.capture(session: { GUISession(state: state) }, image: {
                XCTFail("Rejected session reached the image provider")
                return image
            })
            XCTAssertTrue(result.isError)
            XCTAssertFalse(result.content.contains { $0.dictionary["type"] as? String == "image" })
        }
    }

    func testCaptureDiscardsImageIfSessionBecomesUnavailable() throws {
        let image = try image()
        for state in [GUISession.State.locked, .unavailable] {
            let session = SyntheticSession()
            let result = OwnerScreen.capture(session: { session.value }, image: {
                await Task.yield()
                session.value = GUISession(state: state)
                return image
            })
            XCTAssertTrue(result.isError)
            XCTAssertFalse(result.content.contains { $0.dictionary["type"] as? String == "image" })
        }
    }

    func testUnlockedCaptureReturnsOnlySyntheticImage() throws {
        let image = try image()
        let result = OwnerScreen.capture(session: { GUISession(state: .unlocked) }, image: { image })
        XCTAssertFalse(result.isError, "\(result.asDictionary)")
        XCTAssertEqual(result.content.first?.dictionary["type"] as? String, "image")
    }

    func testEveryInputRejectsBeforeReadingDisplayOrPosting() {
        for state in [GUISession.State.locked, .unavailable] {
            for arguments in inputs {
                rejected {
                    try OwnerScreen.input(arguments, session: { GUISession(state: state) }, accessibility: { true }, postEventAccess: { true }, displayBounds: {
                        XCTFail("Rejected session read the display")
                        return self.bounds
                    }, postEvent: { _ in XCTFail("Rejected session posted an event") })
                }
            }
        }
    }

    func testEveryInputStopsPostingWhenSessionChanges() {
        for state in [GUISession.State.locked, .unavailable] {
            for arguments in inputs {
                let session = SyntheticSession()
                var events = 0
                rejected {
                    try OwnerScreen.input(arguments, session: { session.value }, accessibility: { true }, postEventAccess: { true }, displayBounds: { self.bounds }, postEvent: { _ in
                        events += 1
                        session.value = GUISession(state: state)
                    })
                }
                XCTAssertEqual(events, 1, "\(arguments["kind"] ?? "") continued after session loss")
            }
        }
    }

    func testDragCleanupDoesNotPostIntoChangedSession() {
        let session = SyntheticSession()
        var events: [CGEventType] = []
        rejected {
            try OwnerScreen.input(inputs[1], session: { session.value }, accessibility: { true }, postEventAccess: { true }, displayBounds: { self.bounds }, postEvent: { event in
                events.append(event.type)
                if event.type == .leftMouseDown { session.value = GUISession(state: .locked) }
            })
        }
        XCTAssertEqual(events, [.mouseMoved, .leftMouseDown])
    }

    func testEveryInputRejectsMissingPermissionBeforeReadingDisplayOrPosting() {
        for (accessibility, events, message) in [(false, true, "Accessibility"), (true, false, "event"), (false, false, "Accessibility")] {
            for arguments in inputs {
                XCTAssertThrowsError(try OwnerScreen.input(
                    arguments, session: { GUISession(state: .unlocked) },
                    accessibility: { accessibility }, postEventAccess: { events },
                    displayBounds: {
                        XCTFail("Denied input read the display")
                        return self.bounds
                    }, postEvent: { _ in XCTFail("Denied input posted an event") }
                )) { error in
                    guard case ComputerUseError.permissionDenied = error else {
                        return XCTFail("Expected permission rejection, got \(error)")
                    }
                    XCTAssertTrue(error.localizedDescription.contains(message))
                }
            }
        }
    }

    func testEveryInputStopsPostingWhenPermissionIsRevoked() {
        for revokeAccessibility in [true, false] {
            for arguments in inputs {
                var permitted = true
                var events = 0
                XCTAssertThrowsError(try OwnerScreen.input(
                    arguments, session: { GUISession(state: .unlocked) },
                    accessibility: { !revokeAccessibility || permitted },
                    postEventAccess: { revokeAccessibility || permitted },
                    displayBounds: { self.bounds }, postEvent: { _ in
                        events += 1
                        permitted = false
                    }
                )) { error in
                    guard case ComputerUseError.permissionDenied = error else {
                        return XCTFail("Expected permission rejection, got \(error)")
                    }
                }
                XCTAssertEqual(events, 1, "\(arguments["kind"] ?? "") continued after permission loss")
            }
        }
    }

    func testDragCleanupDoesNotPostAfterPermissionIsRevoked() {
        for revokeAccessibility in [true, false] {
            var permitted = true
            var events: [CGEventType] = []
            XCTAssertThrowsError(try OwnerScreen.input(
                inputs[1], session: { GUISession(state: .unlocked) },
                accessibility: { !revokeAccessibility || permitted },
                postEventAccess: { revokeAccessibility || permitted },
                displayBounds: { self.bounds }, postEvent: { event in
                    events.append(event.type)
                    if event.type == .leftMouseDown { permitted = false }
                }
            )) { error in
                guard case ComputerUseError.permissionDenied = error else {
                    return XCTFail("Expected permission rejection, got \(error)")
                }
            }
            XCTAssertEqual(events, [.mouseMoved, .leftMouseDown])
        }
    }

    func testLineBreaksInTextGoAsTheReturnKey() throws {
        var codes: [Int64] = []
        try OwnerScreen.input(
            ["kind": "text", "text": "ab\r\ncd\n"], session: { GUISession(state: .unlocked) },
            accessibility: { true }, postEventAccess: { true }, displayBounds: { self.bounds },
            postEvent: { codes.append($0.getIntegerValueField(.keyboardEventKeycode)) }
        )
        // Down and up for each: the text, Return, the text, Return.
        XCTAssertEqual(codes, [0, 0, 36, 36, 0, 0, 36, 36])
    }

    func testUnlockedInputsReachOnlyInjectedEventSink() throws {
        for arguments in inputs {
            var events = 0
            try OwnerScreen.input(arguments, session: { GUISession(state: .unlocked) }, accessibility: { true }, postEventAccess: { true }, displayBounds: { bounds }, postEvent: { _ in events += 1 })
            XCTAssertGreaterThan(events, 0)
        }
    }
}

private final class SyntheticSession: @unchecked Sendable {
    var value = GUISession(state: .unlocked)
}
