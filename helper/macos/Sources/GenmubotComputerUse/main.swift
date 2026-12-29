// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import CoreGraphics
import Darwin
import Dispatch
import Foundation

// Genmubot's hands on this Mac. It is an app rather than a bare binary because macOS ties
// Accessibility and Screen Recording to an app. The server reaches it over a Unix socket,
// one line of JSON each way, and nothing else may connect.

let installURL = Bundle.main.bundleURL.deletingLastPathComponent()
let installDirectory = installURL.path
let arguments = CommandLine.arguments
let socketPath: String
let serverPID: pid_t?
let serverToken: Data?
let desktopToken: Data?
let selectedBackend: URL?
if (arguments.count == 7 || arguments.count == 11) && arguments[1] == "--socket" && arguments[3] == "--server-pid" && arguments[5] == "--server-token" {
    let path = URL(fileURLWithPath: arguments[2])
    guard let pid = pid_t(arguments[4]), pid > 0, let token = ServerIdentity.token(arguments[6]),
          arguments[2].hasPrefix("/"), path.lastPathComponent == "cu-\(pid).sock",
          !path.pathComponents.contains(where: { $0.hasSuffix(".app") }) else { exit(1) }
    socketPath = arguments[2]
    serverPID = pid
    serverToken = token
    if arguments.count == 11 {
        guard arguments[7] == "--desktop-token", arguments[9] == "--desktop-backend",
              let token = ServerIdentity.token(arguments[8]), arguments[10].hasPrefix("/") else { exit(1) }
        desktopToken = token
        selectedBackend = URL(fileURLWithPath: arguments[10])
    } else {
        desktopToken = nil
        selectedBackend = nil
    }
} else {
    // Standalone installs keep their existing socket. Embedded helpers must not write into the app.
    guard !installURL.pathComponents.contains(where: { $0.hasSuffix(".app") }) else { exit(1) }
    socketPath = installDirectory + "/computer-use.sock"
    serverPID = nil
    serverToken = nil
    desktopToken = nil
    selectedBackend = nil
}
let serverPath = realpath(installDirectory + "/genmubot", nil).map { path in
    defer { free(path) }
    return String(cString: path)
}
let serverIdentity: ServerIdentity? = serverPID.flatMap { pid in
    guard let token = serverToken,
          let identity = ServerIdentity(pid: pid, token: token, install: installURL, desktopToken: desktopToken, selected: selectedBackend) else { exit(1) }
    return identity
}
let idleSeconds: TimeInterval = 180

var dispatcher = ComputerUseToolDispatcher()
// One action at a time across the whole Mac.
let oneAtATime = NSLock()
var lastCall = Date()
/// Pictures going out keep the helper from idling away.
final class Count: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    var value: Int { lock.lock(); defer { lock.unlock() }; return count }
    func enter(max limit: Int) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard count < limit else { return false }
        count += 1
        return true
    }
    func add(_ n: Int) { lock.lock(); count += n; lock.unlock() }
}
let streaming = Count()

func peerIsServer(_ fd: Int32) -> Bool {
    if let serverIdentity { return serverIdentity.accepts(fd) }
    var pid: pid_t = 0
    var size = socklen_t(MemoryLayout<pid_t>.size)
    guard getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &pid, &size) == 0 else { return false }
    return (serverPID == nil || serverPID == pid) && isServerProcess(pid)
}

func isServerProcess(_ pid: pid_t) -> Bool {
    if let serverIdentity { return serverPID == pid && serverIdentity.isCurrent() }
    var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
    guard proc_pidpath(pid, &path, UInt32(path.count)) > 0 else { return false }
    return String(cString: path) == serverPath
}

func answer(_ value: [String: Any]) -> [String: Any] {
    let data = try? JSONSerialization.data(withJSONObject: value)
    return ToolCallResult.text(data.map { String(decoding: $0, as: UTF8.self) } ?? "{}").asDictionary
}

func focusedWindowTitle(pid: pid_t) -> String {
    let app = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(app, 1)
    for attribute in [kAXFocusedWindowAttribute, kAXMainWindowAttribute] {
        var window: CFTypeRef?
        guard AXUIElementCopyAttributeValue(app, attribute as CFString, &window) == .success, let window else { continue }
        var title: CFTypeRef?
        AXUIElementCopyAttributeValue(window as! AXUIElement, kAXTitleAttribute as CFString, &title)
        return title as? String ?? ""
    }
    return ""
}

func resolveApp(_ query: String) -> [String: Any] {
    guard let app = AppDiscovery.identify(query) else { return answer([:]) }
    return answer([
        "id": app.bundleIdentifier,
        "name": app.name,
        "title": app.pid.map(focusedWindowTitle) ?? "",
        "handle": app.bundleIdentifier,
    ])
}

/// Long text goes in through the clipboard, which is put back afterwards unless the user copied something meanwhile.
func paste(_ arguments: [String: Any]) -> [String: Any] {
    guard let app = arguments["app"] as? String, let text = arguments["text"] as? String else {
        return ToolCallResult.text("paste needs app and text", isError: true).asDictionary
    }
    return withTemporaryPasteboard(.general, text: text) {
        dispatcher.callToolAsResult(name: "press_key", arguments: ["app": app, "key": "cmd+v"]).asDictionary
    }
}

func withTemporaryPasteboard<Result>(_ board: NSPasteboard, text: String, _ perform: () throws -> Result) rethrows -> Result {
    let saved: [NSPasteboardItem] = (board.pasteboardItems ?? []).map { item in
        let copy = NSPasteboardItem()
        for type in item.types {
            if let data = item.data(forType: type) { copy.setData(data, forType: type) }
        }
        return copy
    }
    board.clearContents()
    board.setString(text, forType: .string)
    // Clipboard managers leave transient items out of their history.
    board.setData(Data(), forType: NSPasteboard.PasteboardType("org.nspasteboard.TransientType"))
    let written = board.changeCount
    defer {
        if board.changeCount == written {
            board.clearContents()
            board.writeObjects(saved)
        }
    }
    return try perform()
}

/// An app on its way out can take a moment to go.
func hasExited(_ pid: pid_t) -> Bool {
    for _ in 0..<10 {
        if NSRunningApplication(processIdentifier: pid)?.isTerminated ?? true { return true }
        Thread.sleep(forTimeInterval: 0.1)
    }
    return false
}

func run(_ tool: String, _ arguments: [String: Any], fd: Int32) -> [String: Any] {
    guard !computerOperation.isStopping else {
        return ToolCallResult.text("The helper is shutting down.", isError: true).asDictionary
    }
    switch tool {
    case "control", "status":
        if tool == "control" {
            if arguments["held"] as? Bool == true {
                computerOperation.take()
            } else if computerOperation.state.held {
                guard oneAtATime.try() else { return ToolCallResult.text("The action is still stopping.", isError: true).asDictionary }
                defer { oneAtATime.unlock() }
                let wasHeld = computerOperation.state.held
                do { try computerOperation.release() }
                catch { return ToolCallResult.text(error.localizedDescription, isError: true).asDictionary }
                if wasHeld {
                    OwnerScreen.resetInputState()
                    dispatcher = ComputerUseToolDispatcher()
                }
            }
        }
        let state = computerOperation.state
        return answer([
            "held": state.held,
            "active": state.active,
            "accessibility": AXIsProcessTrusted(),
            "screen_recording": CGPreflightScreenCaptureAccess(),
        ])
    case "request_permissions":
        // macOS asks only once, so every press also opens the page for what is still missing.
        let prompt = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
        let page = !AXIsProcessTrustedWithOptions([prompt: true] as CFDictionary)
            ? "Privacy_Accessibility"
            : !CGRequestScreenCaptureAccess() ? "Privacy_ScreenCapture" : nil
        if let page, let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(page)") {
            NSWorkspace.shared.open(url)
        }
        return answer([:])
    case "screen":
        // Beside whatever a bot is doing: watching must not wait for it. Still counts as use.
        if oneAtATime.try() {
            lastCall = Date()
            oneAtATime.unlock()
        }
        return autoreleasepool { OwnerScreen.capture(display: arguments["display"]).asDictionary }
    case "displays":
        if oneAtATime.try() {
            lastCall = Date()
            oneAtATime.unlock()
        }
        return answer([
            "ok": true,
            "displays": OwnerScreen.activeDisplays().map(\.dictionary),
        ])
    case "clipboard":
        if oneAtATime.try() {
            lastCall = Date()
            oneAtATime.unlock()
        }
        do { return answer(try OwnerClipboard.handle(arguments)) }
        catch { return ToolCallResult.text(error.localizedDescription, isError: true).asDictionary }
    case "power":
        if oneAtATime.try() {
            lastCall = Date()
            oneAtATime.unlock()
        }
        do { return answer(try OwnerPower.handle(arguments)) }
        catch { return ToolCallResult.text(error.localizedDescription, isError: true).asDictionary }
    case "input":
        // The owner's hands. A bot's action that is still stopping has to finish first.
        guard oneAtATime.try() else { return ToolCallResult.text("The action is still stopping.", isError: true).asDictionary }
        defer {
            lastCall = Date()
            oneAtATime.unlock()
        }
        // Asked again here, under the lock a release takes: input sent just before the owner
        // handed back must not land in the middle of a bot's next steps.
        guard computerOperation.state.held else {
            return ToolCallResult.text("Control has been handed back.", isError: true).asDictionary
        }
        do { try OwnerScreen.input(arguments) }
        catch { return ToolCallResult.text(error.localizedDescription, isError: true).asDictionary }
        return answer([:])
    default:
        break
    }
    let ticket = computerOperation.ticket()
    oneAtATime.lock()
    defer {
        lastCall = Date()
        oneAtATime.unlock()
    }
    do {
        try computerOperation.begin(ticket) {
            var byte: UInt8 = 0
            return recv(fd, &byte, 1, MSG_PEEK | MSG_DONTWAIT) == 0
        }
    } catch { return ToolCallResult.text(error.localizedDescription, isError: true).asDictionary }
    defer { computerOperation.finish() }
    switch tool {
    case "resolve_app":
        return resolveApp(arguments["app"] as? String ?? "")
    case "paste":
        return paste(arguments)
    default:
        // An action can quit its app, and whatever step comes next then fails. That isn't a failure.
        let pid = (arguments["app"] as? String).flatMap { AppDiscovery.identify($0)?.pid }
        let result = dispatcher.callToolAsResult(name: tool, arguments: arguments)
        do { try computerOperation.check() }
        catch { return ToolCallResult.text("Computer action cancelled.", isError: true).asDictionary }
        guard result.isError, let pid, hasExited(pid) else { return result.asDictionary }
        return ToolCallResult.text("The app has closed.").asDictionary
    }
}

func serve(_ fd: Int32) {
    defer { close(fd) }
    guard !computerOperation.isStopping, peerIsServer(fd) else { return }
    var line = Data()
    var buffer = [UInt8](repeating: 0, count: 65536)
    while !line.contains(0x0a) {
        let count = read(fd, &buffer, buffer.count)
        guard count > 0 else { return }
        line.append(contentsOf: buffer[..<count])
    }
    guard let request = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any],
          let tool = request["tool"] as? String else { return }
    guard peerIsServer(fd) else { return }
    if tool == "stream" {
        guard streaming.enter(max: 4) else { return }
        defer {
            streaming.add(-1)
            oneAtATime.lock()
            lastCall = Date()
            oneAtATime.unlock()
        }
        // One line first, so the server can check who answers, then pictures until it hangs up.
        var ready = (try? JSONSerialization.data(withJSONObject: answer([:]))) ?? Data()
        ready.append(0x0a)
        guard ready.withUnsafeBytes({ write(fd, $0.baseAddress!, $0.count) }) == ready.count else { return }
        OwnerStream.run(fd: fd, request["arguments"] as? [String: Any] ?? [:])
        return
    }
    let reply = run(tool, request["arguments"] as? [String: Any] ?? [:], fd: fd)
    guard var data = try? JSONSerialization.data(withJSONObject: reply) else { return }
    data.append(0x0a)
    data.withUnsafeBytes { bytes in
        var offset = 0
        while offset < bytes.count {
            let sent = write(fd, bytes.baseAddress! + offset, bytes.count - offset)
            guard sent > 0 else { return }
            offset += sent
        }
    }
    if serverPID != nil {
        // Let the backend check the socket peer after reading the reply.
        _ = Darwin.shutdown(fd, SHUT_WR)
        var peer = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
        _ = poll(&peer, 1, 5000)
    }
}

func listen() -> Int32 {
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    let path = socketPath.utf8CString
    guard path.count <= MemoryLayout.size(ofValue: address.sun_path) else { exit(1) }
    var previous = stat()
    if lstat(socketPath, &previous) == 0 {
        guard previous.st_mode & mode_t(S_IFMT) == mode_t(S_IFSOCK),
              unlink(socketPath) == 0 else { exit(1) }
    }
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { exit(1) }
    withUnsafeMutableBytes(of: &address.sun_path) { target in
        path.withUnsafeBytes { target.copyMemory(from: $0) }
    }
    let bound = withUnsafePointer(to: &address) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
            bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
        }
    }
    guard bound == 0, Darwin.listen(fd, 8) == 0 else { exit(1) }
    return fd
}

func stopHelper() {
    guard computerOperation.stop({
        OwnerScreen.resetInputState()
        DispatchQueue.main.async { exit(0) }
    }) else { return }
    OwnerScreen.resetInputState()
    if serverPID != nil { _ = unlink(socketPath) }
    // Wake the accept thread. The listener closes when the process exits.
    _ = Darwin.shutdown(listener, SHUT_RDWR)
}

umask(0o077)
signal(SIGPIPE, SIG_IGN)
let serverExit = serverPID.map { pid in
    guard isServerProcess(pid) else { exit(1) }
    let source = DispatchSource.makeProcessSource(identifier: pid, eventMask: .exit, queue: .main)
    source.setRegistrationHandler {
        // The server may have exited before the kernel installed the watcher.
        if !isServerProcess(pid) { stopHelper() }
    }
    source.setEventHandler { stopHelper() }
    source.activate()
    return source
}
let listener = listen()
if serverPID != nil {
    atexit {
        // Normal AppKit termination can bypass stopHelper.
        if !computerOperation.isStopping { _ = unlink(socketPath) }
    }
}
let application = NSApplication.shared
application.setActivationPolicy(.accessory)
Thread.detachNewThread {
    while !computerOperation.isStopping {
        let fd = accept(listener, nil, nil)
        guard fd >= 0 else { continue }
        Thread.detachNewThread { serve(fd) }
    }
}
// Leaving hands back whatever background windows it kept awake. The server starts it again.
Timer.scheduledTimer(withTimeInterval: 60, repeats: true) { _ in
    guard oneAtATime.try() else { return }
    defer { oneAtATime.unlock() }
    if streaming.value == 0, Date().timeIntervalSince(lastCall) > idleSeconds { stopHelper() }
}
application.run()
