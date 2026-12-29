// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import XCTest
@testable import GenmubotComputerUse

/// A window that exists only in the test. Its elements belong to processes that cannot exist, so nothing
/// here reads or presses anything in a real app. Frames are in window points.
final class FakeWindow {
    static let bounds = CGRect(x: 100, y: 50, width: 800, height: 600)
    private struct Node {
        var attributes: [String: CFTypeRef]
        var actions: [String]
        var settable: Set<String>
        var children: [AXUIElement] = []
    }
    private var nodes: [pid_t: Node] = [:]
    private var pids: [String: pid_t] = [:]

    init(_ role: String = kAXWindowRole as String, actions: [String] = []) {
        add("window", role, CGRect(origin: .zero, size: Self.bounds.size), in: nil, actions: actions)
    }

    subscript(name: String) -> AXUIElement { AXUIElementCreateApplication(pids[name]!) }
    func name(_ element: AXUIElement) -> String { pids.first { $0.value == pid(of: element) }!.key }

    func add(_ name: String, _ role: String, _ frame: CGRect, in parent: String? = "window",
             actions: [String] = [], settable: Set<String> = [], _ more: [String: CFTypeRef] = [:]) {
        var origin = CGPoint(x: frame.minX + Self.bounds.minX, y: frame.minY + Self.bounds.minY), size = frame.size
        var attributes = more
        attributes[kAXRoleAttribute] = role as CFString
        attributes[kAXPositionAttribute] = AXValueCreate(.cgPoint, &origin)
        attributes[kAXSizeAttribute] = AXValueCreate(.cgSize, &size)
        let pid = pid_t(900_000 + pids.count)
        precondition(pids.updateValue(pid, forKey: name) == nil)
        if let parent {
            attributes[kAXParentAttribute] = self[parent]
            nodes[pids[parent]!]!.children.append(AXUIElementCreateApplication(pid))
        }
        nodes[pid] = Node(attributes: attributes, actions: actions, settable: settable)
    }

    /// Every accessibility read inside `body` is answered from this window.
    func read<T>(_ body: () throws -> T) rethrows -> T {
        try AXSnapshotReadCache.withCache(AXSnapshotReadCache(
            batch: { _ in [:] },
            single: { [nodes] element, attribute in
                guard let node = nodes[pid(of: element)] else { return (.invalidUIElement, nil) }
                var value = node.attributes[attribute]
                if attribute == kAXChildrenAttribute {
                    value = node.children as CFArray
                } else if attribute == kAXRowsAttribute {
                    value = node.children.filter { nodes[pid(of: $0)]?.attributes[kAXRoleAttribute] as? String == kAXRowRole } as CFArray
                }
                return (value == nil ? .noValue : .success, value)
            },
            actions: { [nodes] in (.success, nodes[pid(of: $0)]?.actions) },
            settable: { [nodes] in (.success, nodes[pid(of: $0)]?.settable.contains($1) == true) }
        ), body)
    }

    func render() -> TreeRenderer {
        read {
            var renderer = TreeRenderer(context: RenderContext(
                windowBounds: Self.bounds, focusedElement: nil, textLimit: .defaults
            ))
            renderer.render(self["window"])
            return renderer
        }
    }
}

final class ClickTargetTests: XCTestCase {
    /// With `words`, the line that stands for all the words in the element, and not the element's own.
    private enum Target { case element(String, words: Bool = false), point(CGFloat, CGFloat) }
    /// What a click did: the actions it ran in the app, and where it then clicked for real, if it did.
    private struct Outcome: Equatable {
        var ran: [String] = []
        var clicked: CGPoint?
    }
    private var ran: [String] = []

    /// `onTop` answers what the app has on top at a window point. Without one it gives no answer.
    private func click(
        _ target: Target, in window: FakeWindow, onTop: @escaping (CGPoint) -> String? = { _ in nil },
        app: String = "com.example.app", button: MouseButtonKind = .left, count: Int = 1, method: ClickMethod = .auto,
        results: [AXError] = []
    ) throws -> Outcome {
        ran = []
        var results = results
        let service = ComputerUseService()
        service.performAXAction = { [self] element, action in
            ran.append("\(action) \(window.name(element))")
            return results.isEmpty ? .success : results.removeFirst()
        }
        service.setAXAttribute = { [self] element, attribute, _ in
            ran.append("set \(attribute) \(window.name(element))")
            return results.isEmpty ? .success : results.removeFirst()
        }
        service.elementAtPosition = { _, point in
            onTop(CGPoint(x: point.x - FakeWindow.bounds.minX, y: point.y - FakeWindow.bounds.minY)).map { window[$0] }
        }
        let renderer = window.render()
        let snapshot = AppSnapshot(
            app: RunningAppDescriptor(name: "Example", bundleIdentifier: app, pid: 999_999, runningApplication: .current),
            windowTitle: nil, windowBounds: FakeWindow.bounds, targetWindowID: nil, screenshotData: nil,
            treeLines: renderer.lines, focusedSummary: nil, selectedText: nil, elements: renderer.records
        )
        var index: String?, place: (x: Double, y: Double)?
        switch target {
        case .element(let name, let words):
            index = try String(XCTUnwrap(renderer.records.values.first { CFEqual($0.element, window[name]) && $0.isSyntheticText == words }, name).index)
        case .point(let x, let y):
            place = (x, y)
        }
        let clicked = try window.read {
            try service.clickThroughAccessibility(
                in: snapshot, elementIndex: index, x: place?.x, y: place?.y,
                clickCount: count, button: button, clickMethod: method
            )
        }
        return Outcome(ran: ran, clicked: clicked)
    }

    /// `saying` is what tells the Bot why, or what to do instead.
    private func assertRefused(_ message: String = "", saying words: String = "", _ body: () throws -> Outcome, line: UInt = #line) {
        XCTAssertThrowsError(try body(), message, line: line) { error in
            guard case ComputerUseError.stateUnavailable(let text) = error else { return XCTFail("\(error)", line: line) }
            XCTAssertTrue(words.isEmpty || text.contains(words), text, line: line)
        }
        XCTAssertEqual(ran, [], message, line: line)
    }

    // MARK: A click is a click

    func testATextFieldIsClickedNotSentReturn() throws {
        let window = FakeWindow()
        window.add("search", kAXTextFieldRole as String, CGRect(x: 20, y: 20, width: 200, height: 24), actions: ["AXShowMenu", "AXConfirm"])
        window.add("magnifier", kAXButtonRole as String, CGRect(x: 22, y: 22, width: 20, height: 20), in: "search", actions: ["AXPress"])
        let clicked = Outcome(clicked: CGPoint(x: 120, y: 32))
        XCTAssertEqual(try click(.element("search"), in: window, onTop: { _ in "search" }), clicked)
        XCTAssertEqual(try click(.point(120, 32), in: window, onTop: { _ in "search" }), clicked)
    }

    func testOnlyADoubleClickOpens() throws {
        let window = FakeWindow()
        window.add("file", kAXImageRole as String, CGRect(x: 20, y: 20, width: 40, height: 40), actions: ["AXOpen", "AXShowMenu"])
        XCTAssertEqual(try click(.element("file"), in: window, onTop: { _ in "file" }), Outcome(clicked: CGPoint(x: 40, y: 40)))
        XCTAssertEqual(try click(.element("file"), in: window, onTop: { _ in "file" }, count: 2), Outcome(ran: ["AXOpen file"]))
    }

    // MARK: The element that was named

    func testARowIsClickedInItsMiddleNotPressedThroughItsCheckbox() throws {
        let window = FakeWindow()
        window.add("table", kAXTableRole as String, CGRect(x: 0, y: 100, width: 200, height: 24))
        window.add("row", kAXRowRole as String, CGRect(x: 0, y: 100, width: 200, height: 24), in: "table")
        window.add("cell", kAXCellRole as String, CGRect(x: 0, y: 100, width: 200, height: 24), in: "row")
        let box = CGRect(x: 40, y: 102, width: 40, height: 20)
        window.add("checkbox", kAXCheckBoxRole as String, box, in: "cell", actions: ["AXPress"])
        XCTAssertEqual(
            try click(.element("row"), in: window, onTop: { box.contains($0) ? "checkbox" : "cell" }),
            Outcome(clicked: CGPoint(x: 100, y: 112))
        )
    }

    func testAClickGoesBesideASmallerControlInTheMiddle() throws {
        let window = FakeWindow()
        let row = CGRect(x: 0, y: 100, width: 200, height: 24)
        window.add("row", kAXRowRole as String, row)
        window.add("mixer", kAXGroupRole as String, row, [kAXDescriptionAttribute: "Volume" as CFString])
        window.add("notes", kAXTextAreaRole as String, row)
        for (name, role, holder, action) in [
            ("checkbox", kAXCheckBoxRole, "row", kAXPressAction), ("slider", kAXSliderRole, "mixer", kAXIncrementAction), ("link", "AXLink", "notes", kAXPressAction),
        ] {
            var controls = [name: CGRect(x: 90, y: 102, width: 20, height: 20)]
            window.add(name, role as String, controls[name]!, in: holder, actions: [action as String])
            func onTop(_ point: CGPoint) -> String? { controls.first { $1.contains(point) }?.key ?? holder }
            for method in [ClickMethod.auto, .skyClick] {
                XCTAssertEqual(try click(.element(holder), in: window, onTop: onTop, method: method), Outcome(clicked: CGPoint(x: 50, y: 112)), "\(holder) \(method)")
            }
            controls["star in \(holder)"] = CGRect(x: 40, y: 102, width: 20, height: 20)
            window.add("star in \(holder)", kAXButtonRole as String, controls["star in \(holder)"]!, in: holder, actions: ["AXPress"])
            XCTAssertEqual(try click(.element(holder), in: window, onTop: onTop), Outcome(clicked: CGPoint(x: 150, y: 112)), holder)
        }
    }

    func testWhatIsMostOfAnElementOrAllOverItIsClickedWithIt() throws {
        let window = FakeWindow()
        window.add("button row", kAXRowRole as String, CGRect(x: 0, y: 0, width: 200, height: 24))
        window.add("button", kAXButtonRole as String, CGRect(x: 0, y: 2, width: 130, height: 20), in: "button row", actions: ["AXPress"])
        XCTAssertEqual(try click(.element("button row"), in: window, onTop: { $0.x < 130 ? "button" : "button row" }), Outcome(ran: ["AXPress button"]))
        window.add("grid row", kAXRowRole as String, CGRect(x: 0, y: 100, width: 300, height: 24))
        window.add("grid cell", kAXCellRole as String, CGRect(x: 100, y: 100, width: 100, height: 24), in: "grid row", actions: ["AXPress"])
        XCTAssertEqual(try click(.element("grid row"), in: window, onTop: { _ in "grid cell" }), Outcome(ran: ["AXPress grid cell"]))

        window.add("table", kAXTableRole as String, CGRect(x: 0, y: 200, width: 400, height: 300))
        for index in 0..<3 {
            window.add("row \(index)", kAXRowRole as String, CGRect(x: 0, y: 200 + CGFloat(index) * 100, width: 400, height: 100), in: "table")
        }
        XCTAssertEqual(try click(.element("table"), in: window, onTop: { _ in "row 1" }), Outcome(clicked: CGPoint(x: 200, y: 350)))
        // The rows went since the Bot looked.
        assertRefused { try click(.element("row 1"), in: window, onTop: { _ in "table" }) }
    }

    func testTheWordsOfAGroupAreClickedWhereTheyStart() throws {
        let window = FakeWindow()
        for (name, x, width) in [("wide", 0, 400), ("narrow", 500, 16)] {
            let frame = CGRect(x: x, y: 0, width: width, height: 60)
            window.add(name, kAXGroupRole as String, frame)
            window.add("\(name) picture", kAXImageRole as String, frame, in: name)
            for words in ["Sender", "Subject"] {
                window.add("\(name) \(words)", kAXStaticTextRole as String, frame, in: name, [kAXValueAttribute: words as CFString])
            }
        }
        XCTAssertEqual(try click(.element("wide", words: true), in: window, onTop: { _ in "wide" }), Outcome(clicked: CGPoint(x: 120, y: 30)))
        XCTAssertEqual(try click(.element("narrow", words: true), in: window, onTop: { _ in "narrow" }), Outcome(clicked: CGPoint(x: 508, y: 30)))
    }

    func testAButtonInAListItemIsPressedAndPlainItemsAreSelected() throws {
        let window = FakeWindow()
        window.add("list", kAXListRole as String, CGRect(x: 0, y: 0, width: 800, height: 600), settable: ["AXSelectedChildren"])
        window.add("item", kAXImageRole as String, CGRect(x: 0, y: 0, width: 100, height: 100), in: "list", actions: ["AXPress"])
        window.add("play", kAXButtonRole as String, CGRect(x: 30, y: 30, width: 40, height: 40), in: "item", actions: ["AXPress"])
        window.add("words", kAXStaticTextRole as String, CGRect(x: 0, y: 80, width: 100, height: 16), in: "item")
        XCTAssertEqual(try click(.element("play"), in: window), Outcome(ran: ["AXPress play"]))
        for name in ["item", "words"] {
            XCTAssertEqual(try click(.element(name), in: window), Outcome(ran: ["set AXSelectedChildren list"]), name)
        }
    }

    func testTheButtonAroundTheNamedWordsIsPressedNotTheRowAroundIt() throws {
        let window = FakeWindow()
        window.add("page", "AXWebArea", CGRect(x: 0, y: 0, width: 800, height: 600))
        window.add("row", kAXGroupRole as String, CGRect(x: 0, y: 100, width: 800, height: 40), in: "page", actions: ["AXPress"])
        window.add("archive", kAXButtonRole as String, CGRect(x: 740, y: 108, width: 56, height: 24), in: "row", actions: ["AXPress"],
                   [kAXTitleAttribute: "Archive" as CFString])
        window.add("words", kAXStaticTextRole as String, CGRect(x: 745, y: 112, width: 46, height: 16), in: "archive")
        XCTAssertEqual(try click(.element("words"), in: window, app: "com.electron.example"), Outcome(ran: ["AXPress archive"]))
    }

    func testAWindowThatWillNotComeForwardIsNotClickedInTheMiddle() throws {
        let window = FakeWindow(kAXSheetRole as String)
        window.add("delete", kAXButtonRole as String, CGRect(x: 350, y: 280, width: 100, height: 40), actions: ["AXPress"])
        XCTAssertThrowsError(try click(.element("window"), in: window, onTop: { _ in "delete" }, results: [.failure, .failure]))
        XCTAssertEqual(ran, ["set AXMain window", "set AXFocused window"])
        // The sheet is what the screenshot shows, so a point in it is pressed.
        XCTAssertEqual(try click(.point(400, 300), in: window, onTop: { _ in "delete" }), Outcome(ran: ["AXPress delete"]))
    }

    // MARK: What is on top of it

    private func scrolledPage() -> FakeWindow {
        let window = FakeWindow()
        window.add("reload", kAXButtonRole as String, CGRect(x: 100, y: 10, width: 200, height: 40), actions: ["AXPress"])
        window.add("scroller", kAXScrollAreaRole as String, CGRect(x: 0, y: 60, width: 800, height: 540))
        window.add("page", "AXWebArea", CGRect(x: 0, y: -400, width: 800, height: 2000), in: "scroller")
        window.add("gone", "AXHeading", CGRect(x: 100, y: 20, width: 200, height: 20), in: "page")
        window.add("covered", "AXHeading", CGRect(x: 100, y: 70, width: 200, height: 20), in: "page")
        window.add("shown", "AXHeading", CGRect(x: 100, y: 300, width: 200, height: 20), in: "page")
        window.add("words", kAXStaticTextRole as String, CGRect(x: 100, y: 300, width: 80, height: 20), in: "shown")
        window.add("banner", kAXGroupRole as String, CGRect(x: 0, y: 60, width: 800, height: 50), in: "page",
                   [kAXDescriptionAttribute: "Banner" as CFString])
        window.add("menu", kAXButtonRole as String, CGRect(x: 0, y: 60, width: 800, height: 50), in: "banner", actions: ["AXPress"],
                   [kAXTitleAttribute: "All pages" as CFString])
        return window
    }
    private func topOfScrolledPage(_ point: CGPoint) -> String? {
        point.y < 60 ? "reload" : point.y < 110 ? "menu" : point.y < 320 && point.x < 180 ? "words" : point.y < 320 ? "shown" : "page"
    }

    func testAnElementUnderSomethingElseIsNeverClickedThrough() throws {
        let window = scrolledPage()
        for method in [ClickMethod.auto, .skyClick] {
            for app in ["com.example.app", "com.electron.example"] {
                for (name, words) in [("gone", "Scroll until it shows"), ("covered", "button \"All pages\" on top")] {
                    assertRefused("\(name) \(method) \(app)", saying: words) {
                        try click(.element(name), in: window, onTop: topOfScrolledPage, app: app, method: method)
                    }
                }
                XCTAssertEqual(
                    try click(.element("shown"), in: window, onTop: topOfScrolledPage, app: app, method: method),
                    Outcome(clicked: CGPoint(x: 200, y: 310))
                )
            }
        }
        // The dimmed backdrop of a dialog has no name of its own, so the page answers for it.
        assertRefused("backdrop") { try click(.element("shown"), in: window, onTop: { _ in "page" }) }
    }

    func testAnAppThatGivesNoAnswerIsStillClickedWhereTheElementShows() throws {
        let window = scrolledPage()
        XCTAssertEqual(try click(.element("shown"), in: window), Outcome(clicked: CGPoint(x: 200, y: 310)))
        assertRefused("gone") { try click(.element("gone"), in: window) }
    }

    func testAnElementIsClickedInThePartThatShows() throws {
        let window = FakeWindow()
        window.add("scroller", kAXScrollAreaRole as String, CGRect(x: 0, y: 300, width: 800, height: 100))
        window.add("text", kAXTextAreaRole as String, CGRect(x: 0, y: -1000, width: 800, height: 3000), in: "scroller")
        XCTAssertEqual(try click(.element("text"), in: window, onTop: { _ in "text" }), Outcome(clicked: CGPoint(x: 400, y: 350)))

        // AppKit answers with the cell for the words in it.
        window.add("row", kAXRowRole as String, CGRect(x: 0, y: 500, width: 800, height: 24), [kAXSelectedAttribute: kCFBooleanTrue])
        window.add("cell", kAXCellRole as String, CGRect(x: 0, y: 500, width: 800, height: 24), in: "row")
        window.add("words", kAXStaticTextRole as String, CGRect(x: 10, y: 502, width: 80, height: 20), in: "cell")
        XCTAssertEqual(try click(.element("words"), in: window, onTop: { _ in "cell" }), Outcome(clicked: CGPoint(x: 50, y: 512)))
    }

    func testAPointClickPressesWhatIsOnTopThere() throws {
        let window = FakeWindow()
        window.add("page", "AXWebArea", CGRect(x: 0, y: 0, width: 800, height: 600))
        window.add("choice", kAXButtonRole as String, CGRect(x: 100, y: 100, width: 200, height: 40), in: "page", actions: ["AXPress"])
        window.add("link beneath", "AXLink", CGRect(x: 110, y: 110, width: 60, height: 16), in: "page", actions: ["AXPress"])
        // Chromium's first answer goes by frames alone. The page's own comes with the next question.
        var answers = ["link beneath"]
        XCTAssertEqual(
            try click(.point(120, 115), in: window, onTop: { _ in answers.popLast() ?? "choice" }),
            Outcome(ran: ["AXPress choice"])
        )
        // Bare page over a link, as under a dialog's backdrop.
        XCTAssertEqual(try click(.point(120, 115), in: window, onTop: { _ in "page" }), Outcome(clicked: CGPoint(x: 120, y: 115)))
    }

    /// The screenshot shows one window. A menu, popover or palette over it is not in the picture.
    func testAPointClickLeavesWhatIsNotInThePictureAlone() throws {
        let window = FakeWindow()
        let frame = CGRect(x: 0, y: 0, width: 400, height: 400)
        window.add("format", kAXPopUpButtonRole as String, CGRect(x: 0, y: 0, width: 100, height: 24), actions: ["AXPress"])
        for (over, role, parent) in [("palette", kAXWindowRole, nil), ("menu", kAXMenuRole, "format"), ("popover", kAXPopoverRole, "format"), ("sheet", kAXSheetRole, "window")] {
            window.add(over, role as String, frame, in: parent)
            window.add("erase in \(over)", kAXButtonRole as String, frame, in: over, actions: ["AXPress"])
            XCTAssertEqual(try click(.point(50, 50), in: window, onTop: { _ in "erase in \(over)" }), Outcome(clicked: CGPoint(x: 50, y: 50)), over)
            // These go to whatever window is in front there.
            assertRefused(over) { try click(.point(50, 50), in: window, onTop: { _ in "erase in \(over)" }, button: .right) }
            assertRefused(over) { try click(.point(50, 50), in: window, onTop: { _ in "erase in \(over)" }, count: 3) }
        }
    }

    func testAMenuThePageDrawsIsInThePicture() throws {
        let window = FakeWindow()
        window.add("page", "AXWebArea", CGRect(x: 0, y: 0, width: 800, height: 600))
        window.add("menu", kAXMenuRole as String, CGRect(x: 100, y: 100, width: 200, height: 80), in: "page")
        window.add("choice", kAXMenuItemRole as String, CGRect(x: 100, y: 100, width: 200, height: 40), in: "menu", actions: ["AXPress"])
        window.add("words", kAXStaticTextRole as String, CGRect(x: 110, y: 150, width: 60, height: 16), in: "menu")
        XCTAssertEqual(try click(.point(200, 120), in: window, onTop: { _ in "choice" }), Outcome(ran: ["AXPress choice"]))
        XCTAssertEqual(try click(.element("words"), in: window, onTop: { _ in "words" }), Outcome(clicked: CGPoint(x: 140, y: 158)))
    }

    /// A left click goes to the pictured window by its number, so for what is in a popover it would land under it.
    /// Any other goes to what is in front.
    func testWhatIsInAPopoverIsPressedOrLeftAlone() throws {
        let window = FakeWindow()
        window.add("share", kAXButtonRole as String, CGRect(x: 0, y: 0, width: 100, height: 24), actions: ["AXPress"])
        window.add("popover", kAXPopoverRole as String, CGRect(x: 0, y: 30, width: 400, height: 400), in: "share")
        window.add("copy", kAXButtonRole as String, CGRect(x: 10, y: 40, width: 100, height: 24), in: "popover", actions: ["AXPress"])
        window.add("words", kAXStaticTextRole as String, CGRect(x: 10, y: 80, width: 100, height: 24), in: "popover")
        XCTAssertEqual(try click(.element("copy"), in: window, onTop: { _ in "copy" }), Outcome(ran: ["AXPress copy"]))
        for name in ["words", "popover"] {
            for onTop in [name, nil] {
                assertRefused(name, saying: "set_value") { try click(.element(name), in: window, onTop: { _ in onTop }) }
            }
        }
        let clicked = Outcome(clicked: CGPoint(x: 60, y: 92))
        XCTAssertEqual(try click(.element("words"), in: window, onTop: { _ in "words" }, button: .right), clicked)
        XCTAssertEqual(try click(.element("words"), in: window, onTop: { _ in "words" }, count: 3), clicked)
        assertRefused(saying: "on top") { try click(.element("words"), in: window, onTop: { _ in "share" }, button: .right) }
    }

    func testAnElementUnderAnotherWindowIsClickedInItsOwn() throws {
        let window = FakeWindow()
        window.add("words", kAXStaticTextRole as String, CGRect(x: 0, y: 0, width: 200, height: 40))
        for (over, role, parent) in [("palette", kAXWindowRole, nil), ("menu", kAXMenuRole, "words")] {
            window.add(over, role as String, CGRect(x: 0, y: 0, width: 400, height: 400), in: parent)
            window.add("erase in \(over)", kAXButtonRole as String, CGRect(x: 0, y: 0, width: 400, height: 40), in: over, actions: ["AXPress"])
            for (count, method) in [(1, ClickMethod.auto), (2, .auto), (1, .skyClick)] {
                XCTAssertEqual(
                    try click(.element("words"), in: window, onTop: { _ in "erase in \(over)" }, count: count, method: method),
                    Outcome(clicked: CGPoint(x: 100, y: 20)), over
                )
            }
            assertRefused(over, saying: "on top") { try click(.element("words"), in: window, onTop: { _ in "erase in \(over)" }, button: .right) }
            assertRefused(over, saying: "on top") { try click(.element("words"), in: window, onTop: { _ in "erase in \(over)" }, count: 3) }
        }
    }

    // MARK: Once is enough

    func testAPressThatGetsNoAnswerIsNotRepeated() throws {
        let window = FakeWindow()
        window.add("delete", kAXButtonRole as String, CGRect(x: 100, y: 100, width: 100, height: 40), actions: ["AXPress", "AXOpen"])
        window.add("list", kAXListRole as String, CGRect(x: 0, y: 200, width: 800, height: 100), settable: ["AXSelectedChildren"])
        window.add("item", kAXImageRole as String, CGRect(x: 0, y: 200, width: 100, height: 100), in: "list", actions: ["AXPress"])
        // The app is busy with the dialog the press opened.
        XCTAssertEqual(
            try click(.element("delete"), in: window, onTop: { _ in "delete" }, results: [.cannotComplete]),
            Outcome(ran: ["AXPress delete"])
        )
        XCTAssertEqual(
            try click(.element("item"), in: window, onTop: { _ in "item" }, results: [.cannotComplete]),
            Outcome(ran: ["set AXSelectedChildren list"])
        )
        // The first press took the button away.
        XCTAssertEqual(
            try click(.element("delete"), in: window, onTop: { _ in "window" }, count: 2, results: [.success, .invalidUIElement]),
            Outcome(ran: ["AXPress delete", "AXPress delete"])
        )
        // A secondary action and a menu item go by this alone.
        XCTAssertEqual([AXError.success, .cannotComplete, .failure, .invalidUIElement].map(reachedApp), [true, true, false, false])
    }
}

final class LongListTests: XCTestCase {
    /// The tree of a list scrolled to `first`, of whose rows of 24 points `height` shows. Like AppKit, the list
    /// gives the frame of everything in it, and only the scroll area says what shows.
    private func tree(_ role: String, rows: Int, scrolledTo first: Int, height: CGFloat, below top: CGFloat = 0) -> (list: String, rows: [Int]) {
        let window = FakeWindow()
        window.add("scroller", kAXScrollAreaRole as String, CGRect(x: 0, y: top, width: 400, height: height))
        let frame = CGRect(x: 0, y: top - CGFloat(first) * 24, width: 400, height: CGFloat(rows) * 24)
        window.add("list", role, frame, in: "scroller")
        for row in 0..<rows {
            window.add("row \(row)", kAXRowRole as String, CGRect(x: 0, y: frame.minY + CGFloat(row) * 24, width: 400, height: 24),
                       in: "list", [kAXTitleAttribute: "Entry \(row)" as CFString])
        }
        let lines = window.render().lines
        return (lines[2], lines.dropFirst(3).compactMap { $0.components(separatedBy: "Entry ").last.flatMap { Int($0) } })
    }

    func testALongListShowsTheRowsOnScreenAndSaysWhichTheyAre() {
        for role in [kAXTableRole as String, kAXOutlineRole as String, kAXListRole as String, "AXBrowser"] {
            let scrolled = tree(role, rows: 60, scrolledTo: 45, height: 240)
            XCTAssertEqual(scrolled.rows, Array(45...54), role)
            XCTAssertTrue(scrolled.list.contains("(showing 45-54 of 60 items)"), "\(role): \(scrolled.list)")
        }
        // All that shows, and not only 20 of it.
        XCTAssertEqual(tree(kAXTableRole as String, rows: 60, scrolledTo: 30, height: 600).rows, Array(30...54))
    }

    func testAShortListIsWholeAndAHiddenOneStartsAtTheTop() {
        let short = tree(kAXTableRole as String, rows: 15, scrolledTo: 4, height: 240)
        XCTAssertEqual(short.rows, Array(0..<15))
        XCTAssertFalse(short.list.contains("showing"), short.list)
        let hidden = tree(kAXTableRole as String, rows: 60, scrolledTo: 0, height: 240, below: 700)
        XCTAssertEqual(hidden.rows, Array(0..<20))
        XCTAssertTrue(hidden.list.contains("(showing 0-19 of 60 items)"), hidden.list)
    }
}
