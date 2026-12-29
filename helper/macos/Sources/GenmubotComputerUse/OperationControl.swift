// SPDX-License-Identifier: AGPL-3.0-only
import Foundation

/// Only the socket action thread executes input. The control connection can cancel it concurrently.
final class OperationControl {
    private let lock = NSLock()
    private var held = false
    private var active = false
    private var generation: UInt64 = 0
    private var disconnected: (() -> Bool)?
    private var onShutdown: (() -> Void)?

    var isStopping: Bool {
        lock.lock(); defer { lock.unlock() }
        return onShutdown != nil
    }

    /// Cancel the active action and complete shutdown only after its cleanup.
    func stop(_ complete: @escaping () -> Void) -> Bool {
        lock.lock()
        guard onShutdown == nil else {
            lock.unlock()
            return false
        }
        onShutdown = complete
        let idle = !active
        lock.unlock()
        if idle { complete() }
        return true
    }

    var state: (held: Bool, active: Bool) {
        lock.lock(); defer { lock.unlock() }
        return (held, active)
    }
    func ticket() -> UInt64 {
        lock.lock(); defer { lock.unlock() }
        return generation
    }
    func take() {
        lock.lock(); defer { lock.unlock() }
        if !held { generation &+= 1 }
        held = true
    }
    func release() throws {
        lock.lock(); defer { lock.unlock() }
        guard !active else { throw ComputerUseError.message("The action is still stopping.") }
        held = false
    }
    func begin(_ ticket: UInt64, disconnected: @escaping () -> Bool) throws {
        lock.lock(); defer { lock.unlock() }
        guard onShutdown == nil, !held, ticket == generation, !disconnected() else {
            throw ComputerUseError.message("Computer control changed; this queued action was cancelled.")
        }
        active = true
        self.disconnected = disconnected
    }
    func finish() {
        lock.lock()
        let complete = active ? onShutdown : nil
        active = false
        disconnected = nil
        lock.unlock()
        complete?()
    }
    func check() throws {
        lock.lock(); defer { lock.unlock() }
        if onShutdown != nil {
            throw ComputerUseError.message("Computer action cancelled. The helper is shutting down.")
        }
        if held || disconnected?() == true {
            throw ComputerUseError.message("Computer action cancelled. The owner has control or the caller disconnected.")
        }
    }
}

let computerOperation = OperationControl()
