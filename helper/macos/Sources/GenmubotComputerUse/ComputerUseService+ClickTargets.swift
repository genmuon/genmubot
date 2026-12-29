// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import Foundation

extension ComputerUseService {
    func matchingAction(requested: String, record: ElementRecord) -> String? {
        if let exact = record.rawActions.first(where: { $0.caseInsensitiveCompare(requested) == .orderedSame }) {
            return exact
        }
        let visibleActions = record.role.map { meaningfulRawActions(record.rawActions, role: $0) } ?? record.rawActions
        let matches = visibleActions.filter { rawAction in
            secondaryActionNamesEquivalent(requested, secondaryActionDisplayName(rawAction))
        }
        return matches.count == 1 ? matches[0] : nil
    }

    func invalidSecondaryActionMessage(action: String, record: ElementRecord) -> String {
        invalidSecondaryActionErrorMessage(action: action, elementIndex: record.index)
    }

    /// Clicks `record` through an accessibility action, where it offers one that does what a click does.
    func performAXClick(on record: ElementRecord, snapshot: AppSnapshot, button: MouseButtonKind, clickCount: Int) throws -> Bool {
        let clicked = shouldPreferContainingWebRowAXClick(record, in: snapshot)
            ? try performContainingWebRowClick(for: record, snapshot: snapshot, button: button, clickCount: clickCount)
            : try performPreferredClick(on: record, button: button, clickCount: clickCount)
        if clicked {
            pauseBeforeReadBack(0.15)
        }
        return clicked
    }

    private func performPreferredClick(on record: ElementRecord, button: MouseButtonKind, clickCount: Int) throws -> Bool {
        guard let element = record.element else {
            return false
        }

        switch button {
        case .left:
            if clickCount <= 1, !isInWebArea(element), try selectContainingListItem(for: record, element: element) {
                return true
            }

            if try performAction(named: kAXPressAction as String, on: element, availableActions: record.rawActions, repeatCount: clickCount) {
                return true
            }

            // AXConfirm is Return in the element and AXOpen its double click. A click is neither.
            return try clickCount > 1 && performAction(named: "AXOpen", on: element, availableActions: record.rawActions)
        case .right:
            return try performAction(named: kAXShowMenuAction as String, on: element, availableActions: record.rawActions, repeatCount: clickCount)
        case .middle:
            return false
        }
    }

    private func offers(_ action: String, _ actions: [String]) -> Bool {
        actions.contains { $0.caseInsensitiveCompare(action) == .orderedSame }
    }

    private func selectContainingListItem(for record: ElementRecord, element: AXUIElement) throws -> Bool {
        // A control in an item is pressed. The item itself, and plain words or pictures in it, are selected.
        guard let target = selectableListItem(containing: element),
              CFEqual(target.item, element) || !offers(kAXPressAction as String, record.rawActions)
        else {
            return false
        }

        let result = try setAXAttribute(target.list, kAXSelectedChildrenAttribute, [target.item] as CFArray)

        switch result {
        case .success, .cannotComplete:
            pauseBeforeReadBack(0.15)
            return true
        case .failure, .attributeUnsupported, .actionUnsupported, .noValue, .invalidUIElement, .illegalArgument:
            return false
        default:
            throw ComputerUseError.message("AXUIElementSetAttributeValue(\(kAXSelectedChildrenAttribute)) failed with \(result.rawValue)")
        }
    }

    private func selectableListItem(containing element: AXUIElement) -> (list: AXUIElement, item: AXUIElement)? {
        var current = element
        var directChild = element

        for _ in 0..<8 {
            guard let parent = copyElement(current, attribute: kAXParentAttribute) else {
                return nil
            }

            if stringValue(of: parent, attribute: kAXRoleAttribute) == kAXListRole as String,
               isSettable(of: parent, attribute: kAXSelectedChildrenAttribute)
            {
                return (parent, directChild)
            }

            directChild = parent
            current = parent
        }

        return nil
    }

    private func performAction(named action: String, on element: AXUIElement, availableActions: [String], repeatCount: Int = 1) throws -> Bool {
        guard offers(action, availableActions) else {
            return false
        }

        let attempts = max(repeatCount, 1)
        for index in 0..<attempts {
            let result = try performAXAction(element, action)
            switch result {
            case .success:
                if index < attempts - 1 {
                    Thread.sleep(forTimeInterval: 0.05)
                }
            case .cannotComplete:
                return true
            case .attributeUnsupported where action.caseInsensitiveCompare("AXOpen") == .orderedSame:
                return true
            case .failure, .actionUnsupported, .attributeUnsupported, .noValue, .invalidUIElement, .illegalArgument:
                // The first press of a double click may have taken the element away.
                return index > 0
            default:
                throw ComputerUseError.message("AXUIElementPerformAction(\(action)) failed with \(result.rawValue)")
            }
        }

        return true
    }

    func activateClickTarget(_ record: ElementRecord) throws -> Bool {
        guard let element = record.element else {
            return false
        }

        let raised = try performAction(named: kAXRaiseAction as String, on: element, availableActions: record.rawActions)
        let main = try setBoolAttribute(named: kAXMainAttribute, on: element)
        let focused = try setBoolAttribute(named: kAXFocusedAttribute, on: element)
        guard raised || main || focused else {
            return false
        }

        pauseBeforeReadBack(0.15)
        return true
    }

    private func setBoolAttribute(named attribute: String, on element: AXUIElement) throws -> Bool {
        let result = try setAXAttribute(element, attribute, kCFBooleanTrue)
        switch result {
        case .success:
            return true
        case .failure, .attributeUnsupported, .actionUnsupported, .cannotComplete, .noValue, .invalidUIElement, .illegalArgument:
            return false
        default:
            throw ComputerUseError.message("AXUIElementSetAttributeValue(\(attribute)) failed with \(result.rawValue)")
        }
    }

    /// What the app has on top at `point`, a window point (the space of `ElementRecord.localFrame`), not a screenshot pixel.
    func hitTestElement(at point: CGPoint, in snapshot: AppSnapshot) throws -> ElementRecord? {
        let globalPoint = try windowPointToGlobalPoint(snapshot: snapshot, point: point)
        var hit = elementAtPosition(snapshot.app.pid, globalPoint)
        if snapshot.elements.values.contains(where: { $0.role == axWebAreaRole }) {
            // Chromium answers the first question from frames alone and asks the page meanwhile.
            Thread.sleep(forTimeInterval: 0.1)
            hit = elementAtPosition(snapshot.app.pid, globalPoint)
        }
        guard let hit else {
            return nil
        }

        let rawActions = copyActions(hit) ?? []
        return ElementRecord(
            index: -1,
            element: hit,
            localFrame: resolveLocalFrame(of: hit, windowBounds: snapshot.windowBounds),
            role: stringValue(of: hit, attribute: kAXRoleAttribute),
            rawActions: rawActions,
            prettyActions: rawActions
        )
    }

    /// The window, menu or popover that `element` is in. Nil when the app does not say.
    private func ownWindow(of element: AXUIElement) -> AXUIElement? {
        var window: AXUIElement?
        for holder in [element] + enclosing(element) {
            let role = stringValue(of: holder, attribute: kAXRoleAttribute) ?? ""
            if role == axWebAreaRole {
                window = nil // A page draws its own menus.
            } else if window == nil, ownWindowRoles.contains(role) {
                window = holder
            }
        }
        return window
    }

    /// Whether `record` is in the window the screenshot shows, and not in a menu, popover or other window
    /// over it. Nil when the app does not say.
    func isInPicturedWindow(_ record: ElementRecord, _ snapshot: AppSnapshot) -> Bool? {
        guard let element = record.element, let pictured = snapshot.elements[0]?.element else {
            return nil
        }
        return ownWindow(of: element).map { CFEqual($0, pictured) }
    }

    /// Where in `visible`, the part of `record` that shows, a real click on it goes, and what it lands on there when
    /// that is not `record` itself.
    func clickTarget(for record: ElementRecord, in visible: CGRect, goesToPicture: Bool, snapshot: AppSnapshot) throws -> (point: CGPoint, hit: ElementRecord?) {
        func target(_ share: CGFloat) throws -> (point: CGPoint, hit: ElementRecord?) {
            let point = CGPoint(x: visible.minX + visible.width * share, y: visible.midY)
            return (point, try clickReceiver(for: record, at: point, goesToPicture: goesToPicture, in: snapshot))
        }

        // The words shown for a whole group start at its leading edge.
        let middle = try target(record.isSyntheticText ? min(max(0.3, 20 / visible.width), 0.5) : 0.5)
        guard isOnSmallerControl(middle.hit, in: record, visible: visible, snapshot: snapshot) else {
            return middle
        }
        // The Bot named the row, page or card, and not the button in the middle of it.
        return [0.25, 0.75].lazy.compactMap { try? target($0) }
            .first { !isOnSmallerControl($0.hit, in: record, visible: visible, snapshot: snapshot) } ?? middle
    }

    /// Whether `hit` is in a control or row that `record` holds and that is less than half of it.
    private func isOnSmallerControl(_ hit: ElementRecord?, in record: ElementRecord, visible: CGRect, snapshot: AppSnapshot) -> Bool {
        guard let hit = hit?.element, let element = record.element else {
            return false
        }

        let around = [hit] + enclosing(hit)
        guard let depth = around.firstIndex(where: { CFEqual($0, element) }) else {
            return false
        }
        return around[..<depth].contains {
            let role = stringValue(of: $0, attribute: kAXRoleAttribute)
            let actions = copyActions($0) ?? []
            guard role == kAXRowRole as String || offers(kAXIncrementAction as String, actions)
                || (offers(kAXPressAction as String, actions) && role != kAXCellRole as String)
            else {
                return false
            }
            let part = (resolveLocalFrame(of: $0, windowBounds: snapshot.windowBounds) ?? .null).intersection(visible)
            return part.width * part.height * 2 < visible.width * visible.height
        }
    }

    /// What a real click at `point` lands on, where that is not `record` itself but something in it, or its cell.
    /// Throws where something else is on top there.
    /// Known limit: an app that gives no answer, as for a window on another Space, is clicked unchecked.
    private func clickReceiver(for record: ElementRecord, at point: CGPoint, goesToPicture: Bool, in snapshot: AppSnapshot) throws -> ElementRecord? {
        guard let element = record.element, let hit = try hitTestElement(at: point, in: snapshot), let hitElement = hit.element,
              hit.role != kAXApplicationRole as String, !CFEqual(hitElement, element)
        else {
            return nil
        }

        let windows = [element, hitElement].compactMap(ownWindow)
        let isInOtherWindow = windows.count == 2 && !CFEqual(windows[0], windows[1])
        if goesToPicture, isInOtherWindow {
            return nil // The click goes under it.
        }

        let belongs = ([hitElement] + enclosing(hitElement)).contains { CFEqual($0, element) } || enclosing(element).prefix {
            // Some apps answer with the cell for the words in it. A whole list, pane or page is no such answer.
            let role = stringValue(of: $0, attribute: kAXRoleAttribute) ?? ""
            return role != kAXScrollAreaRole as String && role != axWebAreaRole
                && !usesRowsAsPrimaryRole(role) && !ownWindowRoles.contains(role)
        }.contains { CFEqual($0, hitElement) }
        guard belongs, !isInOtherWindow else {
            throw ComputerUseError.stateUnavailable("element \(record.index) was not clicked, because the app has \(shortName(hitElement)) on top there. If that covers it, close it or scroll it away. Then run get_app_state again, or click by x and y where the screenshot shows the element.")
        }
        return hit
    }

    private func shortName(_ element: AXUIElement) -> String {
        let role = roleDescription(of: element, role: stringValue(of: element, attribute: kAXRoleAttribute) ?? "", subrole: nil)
        let words = [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute]
            .compactMap { stringValue(of: element, attribute: $0) }
            .first { !$0.isEmpty }
        return words.map { "\(role) \"\(sanitizeText($0, textLimit: SnapshotTextLimit(maxCount: 60)))\"" } ?? role
    }

    private func shouldPreferContainingWebRowAXClick(_ record: ElementRecord, in snapshot: AppSnapshot) -> Bool {
        guard let element = record.element else {
            return false
        }

        return shouldPreferContainingWebRowAXClickCandidate(
            role: stringValue(of: element, attribute: kAXRoleAttribute),
            isSyntheticText: record.isSyntheticText,
            hasWebAreaAncestor: isInWebArea(element),
            appName: snapshot.app.name,
            bundleIdentifier: snapshot.app.bundleIdentifier
        )
    }

    private func performContainingWebRowClick(
        for record: ElementRecord,
        snapshot: AppSnapshot,
        button: MouseButtonKind,
        clickCount: Int
    ) throws -> Bool {
        guard
            button == .left,
            clickCount <= 1,
            let element = record.element,
            let targetFrame = record.localFrame
        else {
            return false
        }

        for parent in enclosing(element).prefix(6) {
            if let frame = resolveLocalFrame(of: parent, windowBounds: snapshot.windowBounds),
               isLikelyContainingRowActionFrame(targetFrame: targetFrame, candidateFrame: frame),
               try performAction(named: kAXPressAction as String, on: parent, availableActions: copyActions(parent) ?? [])
            {
                return true
            }
        }

        return false
    }

    private func isInWebArea(_ element: AXUIElement) -> Bool {
        enclosing(element).prefix(12).contains { stringValue(of: $0, attribute: kAXRoleAttribute) == axWebAreaRole }
    }
}
