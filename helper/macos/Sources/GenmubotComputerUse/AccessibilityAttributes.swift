// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

func summarizeTraits(of element: AXUIElement) -> [String] {
    var values: [String] = []

    if boolValue(of: element, attribute: kAXSelectedAttribute) == true {
        values.append("selected")
    }

    if boolValue(of: element, attribute: kAXExpandedAttribute) == true {
        values.append("expanded")
    }

    if boolValue(of: element, attribute: kAXEnabledAttribute) == false {
        values.append("disabled")
    }

    if isSettable(of: element, attribute: kAXValueAttribute) {
        values.append("settable")
    }

    if let valueType = valueTypeTrait(of: element) {
        values.append(valueType)
    }

    return values
}

private func valueTypeTrait(of element: AXUIElement) -> String? {
    guard isSettable(of: element, attribute: kAXValueAttribute) else {
        return nil
    }

    guard let value = attributeValue(of: element, attribute: kAXValueAttribute) else {
        return nil
    }

    if CFGetTypeID(value) == CFStringGetTypeID() {
        return "string"
    }

    if value is NSNumber {
        if numericValueRepresentsBoolean(for: element, value: value) {
            return "boolean"
        }

        return "float"
    }

    return nil
}

func copyElement(_ element: AXUIElement, attribute: String) -> AXUIElement? {
    guard let value = attributeValue(of: element, attribute: attribute),
          CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
    return (value as! AXUIElement)
}

func copyArray(_ element: AXUIElement, attribute: String) -> [AXUIElement]? {
    attributeValue(of: element, attribute: attribute) as? [AXUIElement]
}

func copyActions(_ element: AXUIElement) -> [String]? {
    if let cache = AXSnapshotReadCache.current { return cache.actionNames(element) }
    var actions: CFArray?
    let error = AXUIElementCopyActionNames(element, &actions)
    guard error == .success else {
        return nil
    }

    return actions as? [String]
}

/// Whether the app got an action. `cannotComplete` is also what an app answers from a dialog the action
/// opened, so it is no reason to send the action again. The window read afterwards shows what happened.
func reachedApp(_ result: AXError) -> Bool {
    result == .success || result == .cannotComplete
}

func attributeValue(of element: AXUIElement, attribute: String) -> CFTypeRef? {
    if let cache = AXSnapshotReadCache.current { return cache.value(element, attribute) }
    var value: CFTypeRef?
    let error = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
    guard error == .success else {
        return nil
    }

    return value
}

func stringValue(of element: AXUIElement, attribute: String) -> String? {
    guard let value = attributeValue(of: element, attribute: attribute) else {
        return nil
    }

    if CFGetTypeID(value) == CFStringGetTypeID() {
        guard let string = value as? String else {
            return nil
        }

        return string.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : string
    }

    return nil
}

func copySelectedText(_ element: AXUIElement, textLimit: SnapshotTextLimit = .defaults) -> String? {
    guard let value = stringValue(of: element, attribute: kAXSelectedTextAttribute) else {
        return nil
    }

    let sanitized = sanitizeText(value, textLimit: textLimit)
    return sanitized.isEmpty ? nil : sanitized
}

func boolValue(of element: AXUIElement, attribute: String) -> Bool? {
    guard let value = attributeValue(of: element, attribute: attribute) else {
        return nil
    }

    return value as? Bool
}

func pid(of element: AXUIElement) -> pid_t {
    var processIdentifier: pid_t = 0
    AXUIElementGetPid(element, &processIdentifier)
    return processIdentifier
}

func isSettable(of element: AXUIElement, attribute: String) -> Bool {
    if let cache = AXSnapshotReadCache.current { return cache.isSettable(element, attribute) }
    var settable = DarwinBoolean(false)
    let error = AXUIElementIsAttributeSettable(element, attribute as CFString, &settable)
    return error == .success && settable.boolValue
}

func sanitizedValue(of element: AXUIElement, textLimit: SnapshotTextLimit = .defaults) -> String? {
    if let string = stringValue(of: element, attribute: kAXValueAttribute) {
        let sanitized = sanitizeText(string, textLimit: textLimit)
        return sanitized.isEmpty ? nil : sanitized
    }

    guard let value = attributeValue(of: element, attribute: kAXValueAttribute) else {
        return nil
    }

    if let number = value as? NSNumber {
        if numericValueRepresentsBoolean(for: element, value: value) {
            return number.boolValue ? "on" : "off"
        }

        return number.stringValue
    }

    return nil
}

func placeholderValue(of element: AXUIElement, textLimit: SnapshotTextLimit = .defaults) -> String? {
    for attribute in ["AXPlaceholderValue", "AXPlaceholder"] {
        if let string = stringValue(of: element, attribute: attribute) {
            let sanitized = sanitizeText(string, textLimit: textLimit)
            if !sanitized.isEmpty {
                return sanitized
            }
        }
    }

    return nil
}

private func numericValueRepresentsBoolean(for element: AXUIElement, value: CFTypeRef) -> Bool {
    guard let number = value as? NSNumber else {
        return false
    }

    guard number == 0 || number == 1 else {
        return false
    }

    let role = stringValue(of: element, attribute: kAXRoleAttribute) ?? ""
    let roleText = roleDescription(
        of: element,
        role: role,
        subrole: stringValue(of: element, attribute: kAXSubroleAttribute)
    )

    return roleText == "tab"
        || role == kAXCheckBoxRole as String
        || role == kAXRadioButtonRole as String
}

func urlValue(
    of element: AXUIElement,
    attribute: String,
    textLimit: SnapshotTextLimit = .defaults
) -> String? {
    guard let value = attributeValue(of: element, attribute: attribute) else {
        return nil
    }

    if CFGetTypeID(value) == CFStringGetTypeID(), let string = value as? String {
        let sanitized = sanitizeText(string, textLimit: textLimit)
        return sanitized.isEmpty ? nil : sanitized
    }

    if CFGetTypeID(value) == CFURLGetTypeID(), let url = value as? URL {
        let sanitized = sanitizeText(url.absoluteString, textLimit: textLimit)
        return sanitized.isEmpty ? nil : sanitized
    }

    return nil
}

func displayIdentifierSegment(for element: AXUIElement, role: String, identifier: String?, title: String?) -> String {
    guard let identifier else {
        return ""
    }

    if (role == kAXOutlineRole as String || role == kAXListRole as String), title == identifier {
        return ""
    }

    return " ID: \(identifier)"
}

func resolveLocalFrame(of element: AXUIElement, windowBounds: CGRect?) -> CGRect? {
    guard let positionValue = attributeValue(of: element, attribute: kAXPositionAttribute),
          let sizeValue = attributeValue(of: element, attribute: kAXSizeAttribute),
          CFGetTypeID(positionValue) == AXValueGetTypeID(),
          CFGetTypeID(sizeValue) == AXValueGetTypeID() else { return nil }

    let positionAXValue = positionValue as! AXValue
    let sizeAXValue = sizeValue as! AXValue
    var position = CGPoint.zero
    var size = CGSize.zero
    guard AXValueGetValue(positionAXValue, .cgPoint, &position), AXValueGetValue(sizeAXValue, .cgSize, &size) else {
        return nil
    }

    let frame = CGRect(origin: position, size: size)

    guard let windowBounds else {
        return frame
    }

    return windowRelativeFrame(elementFrame: frame, windowBounds: windowBounds)
}

/// The elements around `element`, nearest first.
/// Known limit: 200 levels, so elements that name each other as parent cannot hold the walk.
func enclosing(_ element: AXUIElement) -> some Sequence<AXUIElement> {
    sequence(first: element) { copyElement($0, attribute: kAXParentAttribute) }.dropFirst().prefix(200)
}

/// What the system draws in a window of its own.
let ownWindowRoles: Set<String> = [
    kAXWindowRole as String, kAXSheetRole as String, kAXDrawerRole as String,
    kAXPopoverRole as String, kAXMenuRole as String,
]

/// Where `element` can show: inside its window and the scroll areas around it.
func viewport(around element: AXUIElement, windowBounds: CGRect?) -> CGRect {
    var region = CGRect.infinite
    for ancestor in enclosing(element) {
        let role = stringValue(of: ancestor, attribute: kAXRoleAttribute) ?? ""
        let isWindow = ownWindowRoles.contains(role)
        if isWindow || role == kAXScrollAreaRole as String,
           let frame = resolveLocalFrame(of: ancestor, windowBounds: windowBounds) {
            region = region.intersection(frame)
        }
        if isWindow { break }
    }
    return region
}

/// What shows of `frame` in `region`. Of something scrolled away Chromium leaves a strip one point thin.
func visiblePart(of frame: CGRect, in region: CGRect) -> CGRect? {
    let part = frame.intersection(region)
    return part.width > 1 && part.height > 1 ? part : nil
}

func windowRelativeFrame(elementFrame: CGRect, windowBounds: CGRect) -> CGRect {
    CGRect(
        x: elementFrame.minX - windowBounds.minX,
        y: elementFrame.minY - windowBounds.minY,
        width: elementFrame.width,
        height: elementFrame.height
    )
}

func roleDescription(of element: AXUIElement, role: String, subrole: String?) -> String {
    if role == kAXRowRole as String {
        return "row"
    }

    if role == kAXGroupRole as String {
        return "container"
    }

    if role == kAXMenuBarItemRole as String {
        return ""
    }

    if role == "AXLink" {
        return "link"
    }

    if role == "AXWebArea" {
        return stringValue(of: element, attribute: kAXRoleDescriptionAttribute) ?? "HTML 内容"
    }

    if let roleDescription = stringValue(of: element, attribute: kAXRoleDescriptionAttribute), !roleDescription.isEmpty {
        return roleDescription.lowercased()
    }

    if let subrole, subrole == kAXStandardWindowSubrole as String {
        return "standard window"
    }

    return humanizeAXToken(role)
}

/// The rows of a list that belong in the tree: all of a short one, of a longer one those on screen, or its
/// first 20 where none is.
func shownRows(_ rows: [AXUIElement], of list: AXUIElement, windowBounds: CGRect?) -> Range<Int> {
    guard rows.count > 20 else {
        return 0..<rows.count
    }

    // The frame of a scrolled list is often that of everything in it.
    let region = viewport(around: list, windowBounds: windowBounds)
        .intersection(resolveLocalFrame(of: list, windowBounds: windowBounds) ?? .infinite)
    func isShown(_ row: AXUIElement) -> Bool {
        resolveLocalFrame(of: row, windowBounds: windowBounds).flatMap { visiblePart(of: $0, in: region) } != nil
    }
    guard let first = rows.firstIndex(where: isShown), let last = rows.lastIndex(where: isShown) else {
        return 0..<20
    }

    return first..<last + 1
}

func displayIdentifier(_ value: String?) -> String? {
    guard let value, !value.isEmpty, !value.hasPrefix("_NS:") else {
        return nil
    }

    return value
}
