// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import Foundation

public final class ComputerUseService {
    private var snapshotsByApp: [String: AppSnapshot] = [:]
    private var invalidatedSnapshotAliases: Set<String> = []

    // The calls a click makes into the app. Tests answer them for a made-up window.
    var performAXAction: (AXUIElement, String) throws -> AXError = { element, action in
        try computerOperation.check(); try requireUsableComputerUseSession()
        return AXUIElementPerformAction(element, action as CFString)
    }
    var setAXAttribute: (AXUIElement, String, CFTypeRef) throws -> AXError = { element, attribute, value in
        try computerOperation.check(); try requireUsableComputerUseSession()
        return AXUIElementSetAttributeValue(element, attribute as CFString, value)
    }
    var elementAtPosition: (pid_t, CGPoint) -> AXUIElement? = { pid, point in
        var element: AXUIElement?
        let result = AXUIElementCopyElementAtPosition(AXUIElementCreateApplication(pid), Float(point.x), Float(point.y), &element)
        return result == .success ? element : nil
    }

    public init() {}

    /// An action's result reads the window back, so the app gets a beat to redraw first.
    func pauseBeforeReadBack(_ interval: TimeInterval) {
        Thread.sleep(forTimeInterval: interval)
    }

    /// The result an action returns: the after-action snapshot.
    func actionResult(for query: String) throws -> ToolCallResult {
        snapshotResult(for: try refreshSnapshot(for: query, recoveryPolicy: .readOnly))
    }

    public func listApps() -> ToolCallResult {
        ToolCallResult.text(
            AppDiscovery.listCatalog()
                .map(\.renderedLine)
                .joined(separator: "\n")
        )
    }

    public func getAppState(
        app query: String,
        textLimit: SnapshotTextLimit = .defaults,
        observation: SnapshotObservationOptions = .defaults
    ) throws -> ToolCallResult {
        try observation.validate()
        return snapshotResult(for: try refreshSnapshot(for: query, textLimit: textLimit, observation: observation))
    }

    func currentSnapshot(for query: String) throws -> AppSnapshot {
        if let snapshot = snapshotsByApp[query.lowercased()] {
            do {
                try computerOperation.check(); try requireUsableComputerUseSession()
            } catch {
                snapshotsByApp.removeAll()
                throw error
            }
            // Keys go to this pid, and a pid can outlive its app and come back as another one.
            if NSRunningApplication(processIdentifier: snapshot.app.pid)?.bundleIdentifier == snapshot.app.bundleIdentifier {
                return snapshot
            }
            snapshotsByApp.removeAll()
            throw ComputerUseError.stateUnavailable("The app has closed or restarted. Call get_app_state again.")
        }

        if invalidatedSnapshotAliases.contains(query.lowercased()) {
            throw ComputerUseError.stateUnavailable(SnapshotObservationOptions.accessibilityOmittedNote)
        }
        return try refreshSnapshot(for: query, recoveryPolicy: .readOnly)
    }

    @discardableResult
    private func refreshSnapshot(
        for query: String,
        textLimit: SnapshotTextLimit = .defaults,
        recoveryPolicy: SnapshotRecoveryPolicy = .allowActivation,
        observation: SnapshotObservationOptions = .defaults
    ) throws -> AppSnapshot {
        // Only get_app_state opens an app or a window. Actions look without: recovery runs
        // `open`, which after an action that quit the app would bring it straight back.
        let app = try recoveryPolicy == .allowActivation ? AppDiscovery.resolve(query) : AppDiscovery.resolveRunning(query)
        let snapshot = try SnapshotBuilder.build(
            for: app,
            textLimit: textLimit,
            recoveryPolicy: recoveryPolicy,
            observation: observation
        )

        rememberSnapshot(snapshot, for: query)
        return snapshot
    }

    func rememberSnapshot(_ snapshot: AppSnapshot, for query: String) {
        let app = snapshot.app
        if !snapshot.observation.includeAX {
            var pids: Set<Int32> = [app.pid]
            if let previous = snapshotsByApp[query.lowercased()] { pids.insert(previous.app.pid) }
            let aliases = snapshotsByApp.compactMap { pids.contains($0.value.app.pid) ? $0.key : nil }
            for alias in aliases {
                snapshotsByApp.removeValue(forKey: alias)
                invalidatedSnapshotAliases.insert(alias)
            }
        }

        let keys = Set([
            query.lowercased(),
            String(app.pid),
            app.name.lowercased(),
            (app.bundleIdentifier ?? "").lowercased(),
        ].filter { !$0.isEmpty })

        for key in keys {
            snapshotsByApp[key] = snapshot
            invalidatedSnapshotAliases.remove(key)
        }

    }

    func lookupElement(snapshot: AppSnapshot, index: String) throws -> ElementRecord {
        guard let parsedIndex = Int(index), let record = snapshot.elements[parsedIndex] else {
            throw ComputerUseError.invalidArguments("unknown element_index '\(index)'")
        }

        return record
    }

    private func snapshotResult(for snapshot: AppSnapshot) -> ToolCallResult {
        var content = [ToolResultContentItem.text(snapshot.renderedText)]
        if let note = snapshot.screenshotNote { content.append(.text(note)) }
        if let screenshotData = snapshot.screenshotData {
            content.append(.screenshotImage(screenshotData))
        }
        return ToolCallResult(content: content)
    }
}
