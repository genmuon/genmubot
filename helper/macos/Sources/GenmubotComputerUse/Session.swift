// SPDX-License-Identifier: AGPL-3.0-only
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation
import Security

struct GUISession: Equatable {
    enum State { case locked, unlocked, unavailable }
    let state: State

    static func current() -> GUISession {
        var sessionID = SecuritySessionId()
        var attributes = SessionAttributeBits()
        guard SessionGetInfo(callerSecuritySession, &sessionID, &attributes) == errSecSuccess,
              attributes.contains(.sessionHasGraphicAccess) else {
            return .init(state: .unavailable)
        }
        return from(dictionary: CGSessionCopyCurrentDictionary() as? [String: Any], effectiveUserID: geteuid(), securitySessionID: sessionID)
    }

    static func from(dictionary: [String: Any]?, effectiveUserID: UInt32, securitySessionID: UInt32?) -> GUISession {
        guard let dictionary,
              boolean(dictionary[kCGSessionOnConsoleKey as String]) == true,
              boolean(dictionary[kCGSessionLoginDoneKey as String]) == true,
              let uid = unsignedNumber(dictionary[kCGSessionUserIDKey as String]),
              let auditID = securitySessionID, auditID != 0,
              uid == effectiveUserID, uid != 0 else {
            return .init(state: .unavailable)
        }
        if let observedAuditID = dictionary["kCGSSessionAuditIDKey"], unsignedNumber(observedAuditID) != auditID {
            return .init(state: .unavailable)
        }
        // This WindowServer key is undocumented. Its absence in a completed GUI
        // login is the usual unlocked representation; malformed values fail closed.
        guard let value = dictionary["CGSSessionScreenIsLocked"] else {
            return .init(state: .unlocked)
        }
        guard let number = value as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
            return .init(state: .unavailable)
        }
        return .init(state: number.boolValue ? .locked : .unlocked)
    }

    private static func boolean(_ value: Any?) -> Bool? {
        guard let number = value as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else { return nil }
        return number.boolValue
    }

    private static func unsignedNumber(_ value: Any?) -> UInt32? {
        guard let number = value as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID() else { return nil }
        let value = number.doubleValue
        guard value.isFinite, value >= 0, value <= Double(UInt32.max), value.rounded(.towardZero) == value else { return nil }
        return UInt32(value)
    }
}

/// Runs before every action: nothing here may touch a locked Mac or someone else's session.
func requireUsableComputerUseSession(_ session: GUISession = .current()) throws {
    switch session.state {
    case .unlocked:
        return
    case .locked:
        throw ComputerUseError.stateUnavailable("The Mac is locked. Ask the user to unlock it.")
    case .unavailable:
        throw ComputerUseError.stateUnavailable("No completed GUI session for the current console user is available. Computer Use cannot operate a login, switched-user, or unknown session.")
    }
}
