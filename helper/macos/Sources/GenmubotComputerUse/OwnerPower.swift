// SPDX-License-Identifier: AGPL-3.0-only
import Darwin
import Dispatch
import Foundation
import IOKit.pwr_mgt

/// Remote display wake and screen lock controls for the owner.
enum OwnerPower {
    private typealias SACLockScreenImmediateFunc = @convention(c) () -> Void

    private static let lockFrameworkPath = "/System/Library/PrivateFrameworks/login.framework/Versions/Current/login"
    private static let cgSessionPath = "/System/Library/CoreServices/Menu Extras/User.menu/Contents/Resources/CGSession"
    private static let pmsetPath = "/usr/bin/pmset"

    static func handle(
        _ arguments: [String: Any],
        wake: () throws -> Void = wakeDisplay,
        lock: () throws -> Void = lockScreen,
        resetInput: () -> Void = { OwnerScreen.resetInputState() }
    ) throws -> [String: Any] {
        switch arguments["action"] as? String {
        case "wake":
            try wake()
            return ["ok": true]
        case "lock":
            resetInput()
            try lock()
            return ["ok": true]
        default:
            throw ComputerUseError.invalidArguments("power action must be wake or lock")
        }
    }

    static func wakeDisplay() throws {
        var assertionID: IOPMAssertionID = 0
        let status = IOPMAssertionDeclareUserActivity(
            "Genmubot remote display wake" as CFString,
            kIOPMUserActiveLocal,
            &assertionID
        )
        guard status == kIOReturnSuccess else {
            throw ComputerUseError.message("Failed to wake display (IOReturn \(status)).")
        }
        let capturedID = assertionID
        if capturedID != 0 {
            DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 5) {
                IOPMAssertionRelease(capturedID)
            }
        }
    }

    static func lockScreen() throws {
        if lockViaPrivateFramework() {
            return
        }
        if FileManager.default.isExecutableFile(atPath: cgSessionPath),
           runCommand(path: cgSessionPath, arguments: ["-suspend"]) {
            return
        }
        if FileManager.default.isExecutableFile(atPath: pmsetPath),
           runCommand(path: pmsetPath, arguments: ["displaysleepnow"]) {
            return
        }
        throw ComputerUseError.message("Failed to lock screen.")
    }

    private static func lockViaPrivateFramework() -> Bool {
        guard let handle = dlopen(lockFrameworkPath, RTLD_LAZY) else {
            return false
        }
        defer { dlclose(handle) }
        guard let symbol = dlsym(handle, "SACLockScreenImmediate") else {
            return false
        }
        let lockFunc = unsafeBitCast(symbol, to: SACLockScreenImmediateFunc.self)
        lockFunc()
        return true
    }

    private static func runCommand(path: String, arguments: [String]) -> Bool {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = arguments
        do {
            try process.run()
            process.waitUntilExit()
            return process.terminationStatus == 0
        } catch {
            return false
        }
    }
}
