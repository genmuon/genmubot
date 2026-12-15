// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

final class ElementRecord {
    let index: Int
    let element: AXUIElement?
    let localFrame: CGRect?
    let role: String?
    let rawActions: [String]
    let prettyActions: [String]
    let isSyntheticText: Bool

    init(
        index: Int,
        element: AXUIElement?,
        localFrame: CGRect?,
        role: String? = nil,
        rawActions: [String],
        prettyActions: [String],
        isSyntheticText: Bool = false
    ) {
        self.index = index
        self.element = element
        self.localFrame = localFrame
        self.role = role
        self.rawActions = rawActions
        self.prettyActions = prettyActions
        self.isSyntheticText = isSyntheticText
    }
}

enum SnapshotRecoveryPolicy: Equatable {
    case allowActivation
    case readOnly
}

public struct AccessibilityTreeLimits: Equatable, Sendable {
    public static let defaultMaxNodeCount = 1200
    public static let defaultMaxDepth = 64
    public static let defaults = AccessibilityTreeLimits(
        maxNodeCount: defaultMaxNodeCount,
        maxDepth: defaultMaxDepth
    )

    public let maxNodeCount: Int
    public let maxDepth: Int

    public init(maxNodeCount: Int = defaultMaxNodeCount, maxDepth: Int = defaultMaxDepth) {
        self.maxNodeCount = maxNodeCount
        self.maxDepth = maxDepth
    }

    public func replacing(maxNodeCount: Int? = nil, maxDepth: Int? = nil) -> AccessibilityTreeLimits {
        AccessibilityTreeLimits(
            maxNodeCount: maxNodeCount ?? self.maxNodeCount,
            maxDepth: maxDepth ?? self.maxDepth
        )
    }
}

@usableFromInline
let defaultTextLimit = 500

public struct SnapshotTextLimit: Equatable, Sendable {
    public static let maxKeyword = "max"
    public static let defaults = SnapshotTextLimit(maxCount: defaultTextLimit)
    public static let max = SnapshotTextLimit(maxCount: nil)

    public let maxCount: Int?

    public init(maxCount: Int = defaultTextLimit) {
        precondition(maxCount > 0, "text limit must be positive")
        self.maxCount = maxCount
    }

    private init(maxCount: Int?) {
        self.maxCount = maxCount
    }
}

private let windowVisibilityRecoveryDelay: TimeInterval = 0.7
let axWebAreaRole = "AXWebArea"
// Chrome needs up to ~2s after AXManualAccessibility before the web tree exists.
private let webAreaRewalkAttempts = 30
private let webAreaRewalkInterval: TimeInterval = 0.1

/// Layer-0 windows ordered above `windowID` on screen, excluding this process
/// (the visual cursor overlay must not count as cover).
func coveringWindowBounds(above windowID: CGWindowID) -> [CGRect] {
    let infoList = CGWindowListCopyWindowInfo([.optionOnScreenAboveWindow, .excludeDesktopElements], windowID) as? [[String: Any]] ?? []
    let ownPID = ProcessInfo.processInfo.processIdentifier
    return infoList.compactMap { info in
        guard
            let ownerPID = info[kCGWindowOwnerPID as String] as? pid_t, ownerPID != ownPID,
            let layer = info[kCGWindowLayer as String] as? Int, layer == 0,
            let boundsDictionary = info[kCGWindowBounds as String] as? NSDictionary,
            let bounds = CGRect(dictionaryRepresentation: boundsDictionary)
        else {
            return nil
        }
        return bounds
    }
}
let axContentsAttribute = "AXContents"
let axVisibleChildrenAttribute = "AXVisibleChildren"
let compactGenericActionTargetMaxWidth: CGFloat = 240
let compactGenericActionTargetMaxHeight: CGFloat = 120

public struct AppSnapshot {
    public let app: RunningAppDescriptor
    public let windowTitle: String?
    public let windowBounds: CGRect?
    let targetWindowID: CGWindowID?
    public let screenshotData: Data?
    let treeLines: [String]
    let focusedSummary: String?
    let selectedText: String?

    let elements: [Int: ElementRecord]
    var screenshotNote: String? = nil
    var observation: SnapshotObservationOptions = .defaults

    public var renderedText: String {
        var lines: [String] = []
        let displayTitle = displayWindowTitle(windowTitle, appName: app.name)
        let appReference = app.bundleIdentifier ?? app.name

        lines.append("App=\(appReference) (pid \(app.pid))")
        lines.append("Window: \(quoted(displayTitle)), App: \(app.name).")
        lines.append(contentsOf: treeLines)
        if !observation.includeAX {
            lines.append(SnapshotObservationOptions.accessibilityOmittedNote)
        }

        if let selectedText, !selectedText.isEmpty {
            lines.append("")
            lines.append("Selected text: [\(selectedText)]")
        } else if let focusedSummary {
            lines.append("")
            lines.append("The focused UI element is \(focusedSummary).")
        }

        return lines.joined(separator: "\n")
    }
}

enum SnapshotBuilder {
    static func build(
        for app: RunningAppDescriptor,
        textLimit: SnapshotTextLimit = .defaults,
        treeLimits: AccessibilityTreeLimits = .defaults,
        recoveryPolicy: SnapshotRecoveryPolicy = .allowActivation,
        observation: SnapshotObservationOptions = .defaults
    ) throws -> AppSnapshot {
        try observation.validate()
        try requireUsableComputerUseSession()

        guard AXIsProcessTrusted() else {
            throw ComputerUseError.permissionDenied("Accessibility permission is required. Ask the user to allow Genmubot Computer Use in System Settings.")
        }

        let appElement = AXUIElementCreateApplication(app.pid)
        let lazyWebAccessibility = observation.includeAX && (enableBestEffortAccessibilityModes(appElement)
            || appHasLazyWebAccessibility(bundleURL: app.runningApplication.bundleURL))
        let systemWide = AXUIElementCreateSystemWide()
        var focusedApplication = copyElement(systemWide, attribute: kAXFocusedApplicationAttribute)
        var focusedWindow = preferredFocusedWindow(appElement: appElement, appPID: app.pid, focusedApplication: focusedApplication, systemWide: systemWide)
        if focusedWindow == nil,
           recoveryPolicy == .allowActivation,
           recoverVisibleWindow(for: app, appElement: appElement, preferredWindow: nil) {
            focusedApplication = copyElement(systemWide, attribute: kAXFocusedApplicationAttribute)
            focusedWindow = preferredFocusedWindow(appElement: appElement, appPID: app.pid, focusedApplication: focusedApplication, systemWide: systemWide)
        }

        var rootWindow: AXUIElement
        guard let resolvedFocusedWindow = focusedWindow else {
            throw ComputerUseError.stateUnavailable(computerUseNoWindowFoundMessage)
        }
        rootWindow = resolvedFocusedWindow

        var windowTitle = stringValue(of: rootWindow, attribute: kAXTitleAttribute)
        // Bind the AX window to its CGWindowID directly when the SPI allows it, so
        // the tree, the capture and every element frame refer to the same window;
        // the title/area heuristics remain the fallback.
        var windowCapture = TimingLog.measure("snapshot.window_capture") {
            WindowCapture.resolve(for: app.pid, exactWindowID: SkyLightSPI.shared.windowID(for: rootWindow), capture: observation.includeScreenshot)
                ?? WindowCapture.resolve(for: app.pid, titleHint: windowTitle, capture: observation.includeScreenshot)
        }
        if windowCapture == nil,
           recoveryPolicy == .allowActivation,
           recoverVisibleWindow(for: app, appElement: appElement, preferredWindow: rootWindow) {
            focusedApplication = copyElement(systemWide, attribute: kAXFocusedApplicationAttribute)
            if let recoveredWindow = preferredFocusedWindow(appElement: appElement, appPID: app.pid, focusedApplication: focusedApplication, systemWide: systemWide) {
                rootWindow = recoveredWindow
                windowTitle = stringValue(of: recoveredWindow, attribute: kAXTitleAttribute)
                windowCapture = WindowCapture.resolve(for: app.pid, exactWindowID: SkyLightSPI.shared.windowID(for: recoveredWindow), capture: observation.includeScreenshot)
                    ?? WindowCapture.resolve(for: app.pid, titleHint: windowTitle, capture: observation.includeScreenshot)
            }
        }

        guard let windowCapture else {
            throw ComputerUseError.stateUnavailable(computerUseNoWindowFoundMessage)
        }

        return buildAccessibilitySnapshot(
            app: app,
            appElement: appElement,
            rootElement: rootWindow,
            windowTitle: windowTitle,
            windowCapture: windowCapture,
            focusedApplication: focusedApplication,
            systemWide: systemWide,
            textLimit: textLimit,
            treeLimits: treeLimits,
            lazyWebAccessibility: lazyWebAccessibility,
            observation: observation
        )
    }

    private static func buildAccessibilitySnapshot(
        app: RunningAppDescriptor,
        appElement: AXUIElement,
        rootElement: AXUIElement,
        windowTitle: String?,
        windowCapture: WindowCapture,
        focusedApplication: AXUIElement?,
        systemWide: AXUIElement,
        textLimit: SnapshotTextLimit,
        treeLimits: AccessibilityTreeLimits,
        lazyWebAccessibility: Bool,
        observation: SnapshotObservationOptions
    ) -> AppSnapshot {
        let windowBounds = windowCapture.bounds
        let screenshot = observation.includeScreenshot ? windowCapture.screenshotResult()
            : ScreenshotEncodingResult(data: nil, note: SnapshotObservationOptions.screenshotOmittedNote)
        let screenshotData = screenshot.data
        guard observation.includeAX else {
            return AppSnapshot(app: app, windowTitle: windowTitle, windowBounds: windowBounds,
                               targetWindowID: windowCapture.windowID,
                               screenshotData: screenshotData, treeLines: [],
                               focusedSummary: nil, selectedText: nil,
                               elements: [:], screenshotNote: screenshot.note,
                               observation: observation)
        }
        let focusedElement = preferredFocusedElement(appElement: appElement, appPID: app.pid, focusedApplication: focusedApplication, systemWide: systemWide)
        let selectedText = focusedElement.flatMap { copySelectedText($0, textLimit: textLimit) }
        let context = RenderContext(
            windowBounds: windowBounds,
            focusedElement: focusedElement,
            textLimit: textLimit,
            treeLimits: treeLimits
        )

        var renderer = TreeRenderer(context: context)
        TimingLog.measure("snapshot.tree_walk") { AXSnapshotReadCache.withSnapshot { renderer.render(rootElement) } }

        // Pin the window's visible state (WindowServer occlusion notifications
        // off) so covering it or moving it to another Space later does not hide
        // its content. Only possible while it is currently unoccluded.
        let pinned = WindowOcclusionKeepAlive.shared.keepVisible(windowID: windowCapture.windowID, bounds: windowBounds)

        // Engines that accept AXManualAccessibility build their web tree lazily
        // and drop it while hidden. Re-walk briefly while the window is visible;
        // when it is hidden, say so instead of waiting.
        var occlusionNote: String?
        if lazyWebAccessibility, !renderer.hasWebArea {
            if pinned {
                for _ in 0..<webAreaRewalkAttempts {
                    Thread.sleep(forTimeInterval: webAreaRewalkInterval)
                    renderer = TreeRenderer(context: context)
                    AXSnapshotReadCache.withSnapshot { renderer.render(rootElement) }
                    if renderer.hasWebArea {
                        break
                    }
                }
            } else {
                occlusionNote = "Note: this window is covered or on another Space, so the app hides its web content and it is not in the tree. Bring the window into view once (covering it afterwards keeps working)."
            }
        }

        if let menuBar = copyElement(appElement, attribute: kAXMenuBarAttribute),
           !CFEqual(menuBar, rootElement)
        {
            AXSnapshotReadCache.withSnapshot { renderer.render(menuBar) }
        }

        var treeLines = renderer.lines
        if let occlusionNote {
            treeLines.append(occlusionNote)
        }

        return AppSnapshot(
            app: app,
            windowTitle: windowTitle,
            windowBounds: windowBounds,
            targetWindowID: windowCapture.windowID,
            screenshotData: screenshotData,
            treeLines: treeLines,
            focusedSummary: renderer.focusedSummary,
            selectedText: selectedText,
            elements: renderer.records,
            screenshotNote: screenshot.note,
            observation: observation
        )
    }

    private static func recoverVisibleWindow(for app: RunningAppDescriptor, appElement: AXUIElement, preferredWindow: AXUIElement?) -> Bool {
        var recovered = false

        if let runningApplication = NSRunningApplication(processIdentifier: app.pid) {
            recovered = runningApplication.unhide() || recovered
        }

        if let bundleIdentifier = app.bundleIdentifier {
            recovered = openBundleIdentifier(bundleIdentifier) || recovered
        }

        if let window = preferredWindow ?? firstAnyWindow(for: appElement) {
            recovered = unminimize(window) || recovered
            recovered = raise(window) || recovered
            recovered = setBoolAttribute(named: kAXMainAttribute as String, on: window) || recovered
            recovered = setBoolAttribute(named: kAXFocusedAttribute as String, on: window) || recovered
        }

        if recovered {
            Thread.sleep(forTimeInterval: windowVisibilityRecoveryDelay)
        }

        return recovered
    }

    private static func openBundleIdentifier(_ bundleIdentifier: String) -> Bool {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/open")
        process.arguments = ["-g", "-b", bundleIdentifier]
        process.standardOutput = Pipe()
        process.standardError = Pipe()

        do {
            try process.run()
            process.waitUntilExit()
            return process.terminationStatus == 0
        } catch {
            return false
        }
    }

    private static func firstWindow(for appElement: AXUIElement) -> AXUIElement? {
        guard let windows = copyArray(appElement, attribute: kAXWindowsAttribute) else {
            return nil
        }

        return windows.first(where: isUsableWindowElement(_:))
    }

    private static func firstAnyWindow(for appElement: AXUIElement) -> AXUIElement? {
        copyElement(appElement, attribute: kAXFocusedWindowAttribute)
            ?? copyArray(appElement, attribute: kAXWindowsAttribute)?.first(where: { stringValue(of: $0, attribute: kAXRoleAttribute) == kAXWindowRole as String })
    }

    private static func unminimize(_ window: AXUIElement) -> Bool {
        guard boolValue(of: window, attribute: kAXMinimizedAttribute) == true else {
            return false
        }

        return AXUIElementSetAttributeValue(window, kAXMinimizedAttribute as CFString, kCFBooleanFalse) == .success
    }

    private static func raise(_ window: AXUIElement) -> Bool {
        guard copyActions(window)?.contains(where: { $0.caseInsensitiveCompare(kAXRaiseAction as String) == .orderedSame }) == true else {
            return false
        }

        return AXUIElementPerformAction(window, kAXRaiseAction as CFString) == .success
    }

    private static func setBoolAttribute(named attribute: String, on element: AXUIElement) -> Bool {
        AXUIElementSetAttributeValue(element, attribute as CFString, kCFBooleanTrue) == .success
    }

    private static func preferredFocusedWindow(appElement: AXUIElement, appPID: pid_t, focusedApplication: AXUIElement?, systemWide: AXUIElement) -> AXUIElement? {
        if let focusedApplication, pid(of: focusedApplication) == appPID {
            return usableWindowElement(from: copyElement(systemWide, attribute: kAXFocusedWindowAttribute))
                ?? usableWindowElement(from: copyElement(focusedApplication, attribute: kAXFocusedWindowAttribute))
                ?? firstWindow(for: focusedApplication)
                ?? usableWindowElement(from: copyElement(appElement, attribute: kAXFocusedWindowAttribute))
                ?? firstWindow(for: appElement)
        }

        return usableWindowElement(from: copyElement(appElement, attribute: kAXFocusedWindowAttribute)) ?? firstWindow(for: appElement)
    }

    private static func usableWindowElement(from element: AXUIElement?) -> AXUIElement? {
        guard let element, isUsableWindowElement(element) else {
            return nil
        }

        return element
    }

    private static func isUsableWindowElement(_ element: AXUIElement) -> Bool {
        isSnapshotRootRole(stringValue(of: element, attribute: kAXRoleAttribute))
            && boolValue(of: element, attribute: kAXMinimizedAttribute) != true
    }

    private static func preferredFocusedElement(appElement: AXUIElement, appPID: pid_t, focusedApplication: AXUIElement?, systemWide: AXUIElement) -> AXUIElement? {
        if let focusedApplication, pid(of: focusedApplication) == appPID {
            return copyElement(systemWide, attribute: kAXFocusedUIElementAttribute)
                ?? copyElement(focusedApplication, attribute: kAXFocusedUIElementAttribute)
                ?? copyElement(appElement, attribute: kAXFocusedUIElementAttribute)
        }

        return copyElement(appElement, attribute: kAXFocusedUIElementAttribute)
    }

}

/// A sheet (an open/save panel, a "Leave site?" prompt) is the app's focused
/// window while it blocks the window under it, so it roots the snapshot itself:
/// the tree, the screenshot and the input target then all come from the sheet,
/// also in apps whose own window tree leaves the sheet out (Firefox).
func isSnapshotRootRole(_ role: String?) -> Bool {
    role == kAXWindowRole as String || role == kAXSheetRole as String
}

/// Returns `true` when the app accepts `AXManualAccessibility`, i.e. it builds
/// its (web) accessibility tree lazily on request. Native AppKit apps report
/// the attribute as unsupported, which is the app-agnostic signal used instead
/// of bundle-identifier lists.
@discardableResult
private func enableBestEffortAccessibilityModes(_ appElement: AXUIElement) -> Bool {
    // Chromium/Electron apps may withhold parts of their AX tree until manual
    // accessibility is enabled. These private attributes are best-effort and
    // harmlessly fail on apps that do not support them.
    let manual = AXUIElementSetAttributeValue(appElement, "AXManualAccessibility" as CFString, kCFBooleanTrue)
    _ = AXUIElementSetAttributeValue(appElement, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
    return manual == .success
}

private func displayWindowTitle(_ value: String?, appName: String) -> String {
    guard let value, !value.isEmpty else {
        return appName
    }

    if value.hasPrefix("\(appName) –") {
        return appName
    }

    return value
}

private func quoted(_ value: String) -> String {
    "\"\(value)\""
}
