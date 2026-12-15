// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import Foundation

extension ComputerUseService {
    public func typeText(app query: String, text: String, keyMethod: KeyMethod = .auto) throws -> ToolCallResult {
        let snapshot = try currentSnapshot(for: query)

        if text.isEmpty { return try actionResult(for: query) }

        if keyMethod == .skyKey {
            let target = try skyKeyTarget(for: snapshot)
            try InputSimulation.typeTextWithSkyLight(text, windowID: target.windowID, pid: target.pid)
            return try actionResult(for: query)
        }

        // The focus now, not at the snapshot's read: a key since then (⌘S opening a save sheet,
        // ⌘L) moves it, and text meant for the sheet went into the document under it.
        guard let focused = Self.focusedElement(pid: snapshot.app.pid) else {
            throw ComputerUseError.stateUnavailable("type_text could not read the app's current focused element. Focus a text entry area and try again.")
        }
        if try typeTextUsingAccessibility(text, on: focused, pid: snapshot.app.pid) {
            pauseBeforeReadBack(0.1)
            return try actionResult(for: query)
        }

        guard canTypeTextUsingKeyboardFallback(on: focused) else {
            throw ComputerUseError.stateUnavailable("type_text requires a focused editable text element. Click a text entry area first, or use set_value on a settable text element.")
        }

        try requireCurrentTextFocus(focused, pid: snapshot.app.pid)
        try InputSimulation.typeText(text, pid: snapshot.app.pid)
        return try actionResult(for: query)
    }

    private static func focusedElement(pid: pid_t) -> AXUIElement? {
        var focused: CFTypeRef?
        let appElement = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(appElement, 0.2)
        guard AXUIElementCopyAttributeValue(appElement, kAXFocusedUIElementAttribute as CFString, &focused) == .success,
              let focused, CFGetTypeID(focused) == AXUIElementGetTypeID() else { return nil }
        return (focused as! AXUIElement)
    }

    public func pressKey(app query: String, key: String, keyMethod: KeyMethod = .auto) throws -> ToolCallResult {
        let snapshot = try currentSnapshot(for: query)

        // AppKit fires menu shortcuts only for the active app; sky_key presses the menu item itself.
        let menuShortcut = try skyMenuKeyEquivalent(for: KeyPressParser.parse(key)) != nil
        if keyMethod == .skyKey || (menuShortcut && SkyLightSPI.shared.capability.isAvailable) {
            let target = try skyKeyTarget(for: snapshot)
            try InputSimulation.pressKeyWithSkyLight(key, windowID: target.windowID, pid: target.pid)
            // A new window comes back blank until it has drawn.
            pauseBeforeReadBack(0.15)
            return try actionResult(for: query)
        }

        try InputSimulation.pressKey(key, pid: snapshot.app.pid)
        pauseBeforeReadBack(0.15)
        return try actionResult(for: query)
    }

    private func skyKeyTarget(for snapshot: AppSnapshot) throws -> SkyKeyboardTarget {
        guard let windowID = snapshot.targetWindowID else {
            throw ComputerUseError.stateUnavailable(
                "key_method 'sky_key' requires a current on-screen target window. Run get_app_state again."
            )
        }

        return SkyKeyboardTarget(windowID: windowID, pid: snapshot.app.pid)
    }

    public func setValue(app query: String, elementIndex: String, value: String) throws -> ToolCallResult {
        let snapshot = try currentSnapshot(for: query)
        let record = try lookupElement(snapshot: snapshot, index: elementIndex)

        guard let element = record.element else {
            throw ComputerUseError.stateUnavailable("element \(elementIndex) has no backing accessibility object")
        }

        guard try isSettableForSetValue(element: element, attribute: kAXValueAttribute) else {
            throw ComputerUseError.message(nonSettableSetValueErrorMessage)
        }

        try computerOperation.check(); try requireUsableComputerUseSession()
        let result = AXUIElementSetAttributeValue(element, kAXValueAttribute as CFString, value as CFString)
        guard result == .success else {
            throw ComputerUseError.message("AXUIElementSetAttributeValue failed with \(result.rawValue)")
        }

        pauseBeforeReadBack(0.1)
        return try actionResult(for: query)
    }

    public func selectText(
        app query: String,
        elementIndex: String,
        text: String,
        prefix: String?,
        suffix: String?,
        selection: TextSelectionMode
    ) throws -> ToolCallResult {
        let snapshot = try currentSnapshot(for: query)
        let record = try lookupElement(snapshot: snapshot, index: elementIndex)

        try computerOperation.check(); try requireUsableComputerUseSession()
        guard let element = record.element else {
            throw ComputerUseError.stateUnavailable("element \(elementIndex) has no backing accessibility object")
        }
        guard let value = stringValue(of: element, attribute: kAXValueAttribute) else {
            throw ComputerUseError.message(selectTextUnreadableValueErrorMessage(elementIndex: elementIndex))
        }
        let target = try resolveTextSelection(value: value, text: text, prefix: prefix, suffix: suffix,
                                             selection: selection, elementIndex: elementIndex)
        var settable = DarwinBoolean(false)
        guard AXUIElementIsAttributeSettable(element, kAXSelectedTextRangeAttribute as CFString, &settable) == .success,
              settable.boolValue else {
            throw ComputerUseError.message("element \(elementIndex) does not support setting an accessibility text range")
        }
        try applyVerifiedTextSelection(
            target: target, originalValue: value,
            validate: { try computerOperation.check(); try requireUsableComputerUseSession() },
            readValue: { stringValue(of: element, attribute: kAXValueAttribute) },
            writeRange: { try AccessibilityTextSelection.writeRange($0, to: element) },
            readRange: { AccessibilityTextSelection.readRange(of: element) }
        )
        return try actionResult(for: query)
    }

    private func resolveTextSelection(value: String, text: String, prefix: String?, suffix: String?,
                                      selection: TextSelectionMode, elementIndex: String) throws -> TextSelectionTarget {
        do {
            return try TextSelectionResolver.resolve(value: value, text: text, prefix: prefix, suffix: suffix, selection: selection)
        } catch let error as TextSelectionResolverError {
            throw ComputerUseError.message(selectTextErrorMessage(error, elementIndex: elementIndex))
        }
    }

    func isSettable(element: AXUIElement, attribute: String) -> Bool {
        var settable: DarwinBoolean = false
        let result = AXUIElementIsAttributeSettable(element, attribute as CFString, &settable)
        return result == .success && settable.boolValue
    }

    private func isSettableForSetValue(element: AXUIElement, attribute: String) throws -> Bool {
        var settable = DarwinBoolean(false)
        let result = AXUIElementIsAttributeSettable(element, attribute as CFString, &settable)
        return try setValueAttributeIsSettable(
            result: result,
            settable: settable.boolValue,
            attribute: attribute
        )
    }

    private func requireCurrentTextFocus(_ element: AXUIElement, pid: pid_t) throws {
        try computerOperation.check(); try requireUsableComputerUseSession()
        guard let current = Self.focusedElement(pid: pid), CFEqual(element, current) else {
            throw ComputerUseError.stateUnavailable("type_text focus changed before input. Read the app state and try again.")
        }
    }

    private func selectedRange(of element: AXUIElement) -> CFRange? {
        var raw: CFTypeRef?
        var range = CFRange()
        guard AXUIElementCopyAttributeValue(element, kAXSelectedTextRangeAttribute as CFString, &raw) == .success,
              let raw, CFGetTypeID(raw) == AXValueGetTypeID(),
              AXValueGetType(raw as! AXValue) == .cfRange,
              AXValueGetValue(raw as! AXValue, .cfRange, &range) else { return nil }
        return range
    }

    private func typeTextUsingAccessibility(_ text: String, on element: AXUIElement, pid: pid_t) throws -> Bool {
        let attribute: String
        let value: String
        var caret: Int?
        // SelectedText preserves the selection/caret and rich text. It can be
        // writable even when replacing the entire AXValue is not supported.
        if isSettable(element: element, attribute: kAXSelectedTextAttribute) {
            attribute = kAXSelectedTextAttribute
            value = text
        } else {
            let valueWritable = isSettable(element: element, attribute: kAXValueAttribute)
            let rangeWritable = isSettable(element: element, attribute: kAXSelectedTextRangeAttribute)
            let originalValue = stringValue(of: element, attribute: kAXValueAttribute)
            let currentSelection = selectedRange(of: element)
            if inputFallbackDebugEnabled(environment: ProcessInfo.processInfo.environment) {
                fputs("[genmubot-computer-use] type_text value_writable=\(valueWritable) range_writable=\(rangeWritable) value_readable=\(originalValue != nil) selection_readable=\(currentSelection != nil)\n", stderr)
            }
            guard valueWritable, rangeWritable, let original = originalValue, let selection = currentSelection else { return false }
            // Retain placeholder handling, but never splice a range into a
            // synthesized descendant string that differs from the reported value.
            let editable = editableBaseValue(for: element)
            let base = editable.isEmpty && !normalizeEditablePlaceholderText(original).isEmpty ? editable : original
            guard let replacement = typedTextReplacement(value: base, selection: selection, text: text) else { return false }
            guard stringValue(of: element, attribute: kAXValueAttribute) == original,
                  let current = selectedRange(of: element), current.location == selection.location, current.length == selection.length
            else { throw ComputerUseError.stateUnavailable("type_text text or selection changed before input. Read the app state and try again.") }
            attribute = kAXValueAttribute
            value = replacement.value
            caret = replacement.caret
        }

        try requireCurrentTextFocus(element, pid: pid)
        let result = AXUIElementSetAttributeValue(element, attribute as CFString, value as CFString)
        guard result == .success else {
            // A failed/timed-out write may already have changed the control.
            // Never append or resend the same input through another path.
            throw ComputerUseError.message("type_text AXUIElementSetAttributeValue(\(attribute)) failed with \(result.rawValue). Read the current text before retrying.")
        }
        if let caret {
            try requireCurrentTextFocus(element, pid: pid)
            guard stringValue(of: element, attribute: kAXValueAttribute) == value else {
                throw ComputerUseError.stateUnavailable("type_text value changed after writing; caret was not moved. Read the current text before retrying.")
            }
            var range = CFRange(location: caret, length: 0)
            guard let axRange = AXValueCreate(.cfRange, &range),
                  AXUIElementSetAttributeValue(element, kAXSelectedTextRangeAttribute as CFString, axRange) == .success,
                  let applied = selectedRange(of: element), applied.location == caret, applied.length == 0
            else { throw ComputerUseError.stateUnavailable("type_text wrote the text but could not restore the caret. Read the current text before retrying.") }
        }
        return true
    }

    private func canTypeTextUsingKeyboardFallback(on element: AXUIElement) -> Bool {
        let role = stringValue(of: element, attribute: kAXRoleAttribute)
        let roleDescription = role.flatMap {
            stringValue(of: element, attribute: kAXRoleDescriptionAttribute) ?? humanizedRoleDescription(for: $0)
        }
        return canUseKeyboardTextFallback(
            role: role,
            roleDescription: roleDescription,
            isValueSettable: isSettable(element: element, attribute: kAXValueAttribute)
        )
    }

    private func humanizedRoleDescription(for role: String) -> String {
        if role == kAXTextFieldRole as String {
            return "text field"
        }

        switch role {
        case "AXTextArea", "AXTextView":
            return "text entry area"
        default:
            return ""
        }
    }

    private func editableBaseValue(for element: AXUIElement) -> String {
        let childTextValues = editableDescendantTextValues(in: element)
            .filter { !looksLikeEditablePlaceholder($0) }
        if !childTextValues.isEmpty {
            return childTextValues.joined()
        }

        guard let currentValue = stringValue(of: element, attribute: kAXValueAttribute) else {
            return ""
        }

        let normalizedValue = normalizeEditablePlaceholderText(currentValue)
        if normalizedValue.isEmpty || looksLikeEditablePlaceholder(normalizedValue) {
            return ""
        }

        for attribute in ["AXPlaceholderValue", "AXPlaceholder"] {
            guard let placeholder = stringValue(of: element, attribute: attribute) else {
                continue
            }

            if normalizedValue == normalizeEditablePlaceholderText(placeholder) {
                return ""
            }
        }

        return currentValue
    }

    private func editableDescendantTextValues(in element: AXUIElement, depth: Int = 0) -> [String] {
        guard depth < 4 else {
            return []
        }

        var values: [String] = []
        for child in copyChildren(of: element) {
            if stringValue(of: child, attribute: kAXRoleAttribute) == kAXStaticTextRole as String,
               let value = stringValue(of: child, attribute: kAXValueAttribute)
                    ?? stringValue(of: child, attribute: kAXTitleAttribute)
            {
                let normalized = normalizeEditablePlaceholderText(value)
                if !normalized.isEmpty {
                    values.append(normalized)
                }
            }

            values.append(contentsOf: editableDescendantTextValues(in: child, depth: depth + 1))
        }

        return values
    }

    private func looksLikeEditablePlaceholder(_ value: String) -> Bool {
        let normalized = normalizeEditablePlaceholderText(value)
        return normalized == "沟通时请保持“公开可接受”"
    }

    private func normalizeEditablePlaceholderText(_ value: String) -> String {
        value
            .replacingOccurrences(of: "\u{200B}", with: "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
