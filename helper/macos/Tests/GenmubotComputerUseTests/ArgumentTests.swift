// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import Foundation
import XCTest
@testable import GenmubotComputerUse

final class ArgumentTests: XCTestCase {
    private func json(_ text: String) throws -> [String: Any] {
        try XCTUnwrap(JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any])
    }

    func testElementIndexesRejectBooleansAndOverflow() throws {
        let values = try json(#"{"boolean":true,"overflow":9223372036854775808,"fraction":1.5,"index":12}"#)
        for key in ["boolean", "overflow", "fraction"] {
            XCTAssertNil(normalizedElementIndexArgument(values[key]), key)
        }
        XCTAssertEqual(normalizedElementIndexArgument(values["index"]), "12")
        XCTAssertEqual(normalizedElementIndexArgument("12"), "12")
    }

    func testInvalidNumericInputsFailBeforeOpeningAnyApp() throws {
        let dispatcher = ComputerUseToolDispatcher()
        for value in ["true", "0", "1.5", "9223372036854775808", "1e100"] {
            let arguments = try json("{\"app\":\"unused\",\"click_count\":\(value)}")
            XCTAssertThrowsError(try dispatcher.callTool(name: "click", arguments: arguments)) { error in
                XCTAssertTrue(error.localizedDescription.contains("click_count"), error.localizedDescription)
            }
            let limits = try json("{\"app\":\"unused\",\"text_limit\":\(value)}")
            XCTAssertThrowsError(try dispatcher.callTool(name: "get_app_state", arguments: limits)) { error in
                XCTAssertTrue(error.localizedDescription.contains("text_limit"), error.localizedDescription)
            }
        }
        for value in ["true", "\"2\"", "1e100"] {
            let arguments = try json("{\"app\":\"unused\",\"x\":\(value),\"y\":1}")
            XCTAssertThrowsError(try dispatcher.callTool(name: "click", arguments: arguments)) { error in
                XCTAssertTrue(error.localizedDescription.contains("x must"), error.localizedDescription)
            }
        }
    }
    func testTakeoverWaitsForActualCompletionAndInvalidatesQueuedActions() throws {
        let control = OperationControl()
        let queued = control.ticket()
        try control.begin(queued, disconnected: { false })
        control.take()
        XCTAssertTrue(control.state.active)
        XCTAssertTrue(control.state.held)
        XCTAssertThrowsError(try control.check())
        XCTAssertThrowsError(try control.release())
        control.finish()
        XCTAssertFalse(control.state.active)
        try control.release()
        XCTAssertThrowsError(try control.begin(queued, disconnected: { false }))
        try control.begin(control.ticket(), disconnected: { false })
        XCTAssertNoThrow(try control.check())
        control.finish()
    }

    func testDisconnectedCallerCancelsAtNextCheckpoint() throws {
        let control = OperationControl()
        var disconnected = false
        try control.begin(control.ticket(), disconnected: { disconnected })
        disconnected = true
        XCTAssertThrowsError(try control.check())
        XCTAssertTrue(control.state.active)
        control.finish()
        XCTAssertFalse(control.state.active)
    }

    func testWhatTheUserCopiesDuringAPasteStays() {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        XCTAssertTrue(board.setString("copied before", forType: .string))
        withTemporaryPasteboard(board, text: "pasted") {
            XCTAssertEqual(board.string(forType: .string), "pasted")
            board.clearContents()
            XCTAssertTrue(board.setString("copied meanwhile", forType: .string))
        }
        XCTAssertEqual(board.string(forType: .string), "copied meanwhile")
    }

    func testShutdownWaitsForClipboardAndMouseCleanup() throws {
        let control = OperationControl()
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        XCTAssertTrue(board.setString("original", forType: .string))
        let queued = control.ticket()
        var mouseIsDown = false
        var completions = 0

        func action() throws {
            try control.begin(queued, disconnected: { false })
            defer { control.finish() }
            try withTemporaryPasteboard(board, text: "temporary") {
                mouseIsDown = true
                defer { mouseIsDown = false }
                XCTAssertTrue(control.stop {
                    XCTAssertFalse(mouseIsDown)
                    XCTAssertEqual(board.string(forType: .string), "original")
                    completions += 1
                })
                XCTAssertFalse(control.stop { XCTFail("Duplicate shutdown completed") })
                XCTAssertTrue(control.state.active)
                XCTAssertEqual(board.string(forType: .string), "temporary")
                XCTAssertEqual(completions, 0)
                XCTAssertThrowsError(try control.check())
                XCTAssertThrowsError(try control.begin(queued, disconnected: { false }))
            }
        }

        try action()
        XCTAssertFalse(control.state.active)
        XCTAssertEqual(completions, 1)
        XCTAssertThrowsError(try control.begin(control.ticket(), disconnected: { false }))
    }
}
