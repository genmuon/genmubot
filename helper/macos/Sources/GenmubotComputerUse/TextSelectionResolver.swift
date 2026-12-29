// SPDX-License-Identifier: AGPL-3.0-only
import Foundation

/// A resolved accessibility selection target.
///
/// Offsets are UTF-16 code units because `kAXSelectedTextRangeAttribute` carries a `CFRange`
/// whose units follow the backing `CFString`, not Swift `Character` counts.
public struct TextSelectionTarget: Equatable, Sendable {
    public let location: Int
    public let length: Int
}

public enum TextSelectionResolverError: Error, Equatable {
    case emptyText
    case notFound
    case ambiguous(occurrenceCount: Int)
}

public enum TextSelectionResolver {
    /// Resolves `text` inside `value`, optionally disambiguated by the text immediately before
    /// (`prefix`) and after (`suffix`) it, into the range `select_text` should select.
    ///
    /// Every possible placement counts as an occurrence, including overlapping ones, so an
    /// ambiguous target fails closed instead of silently selecting the first match.
    public static func resolve(
        value: String,
        text: String,
        prefix: String?,
        suffix: String?
    ) throws -> TextSelectionTarget {
        guard !text.isEmpty else {
            throw TextSelectionResolverError.emptyText
        }

        let leading = normalized(prefix)
        let trailing = normalized(suffix)
        let needle = leading + text + trailing
        let haystack = value as NSString
        let (firstOccurrence, occurrenceCount) = occurrences(of: needle, in: haystack)

        guard let first = firstOccurrence else {
            throw TextSelectionResolverError.notFound
        }

        guard occurrenceCount == 1 else {
            throw TextSelectionResolverError.ambiguous(occurrenceCount: occurrenceCount)
        }

        return TextSelectionTarget(
            location: first.location + (leading as NSString).length,
            length: (text as NSString).length
        )
    }

    private static func normalized(_ value: String?) -> String {
        guard let value, !value.isEmpty else {
            return ""
        }

        return value
    }

    private static func occurrences(of needle: String, in haystack: NSString) -> (NSRange?, Int) {
        guard haystack.length > 0, !needle.isEmpty else { return (nil, 0) }
        var first: NSRange?
        var count = 0
        var searchLocation = 0
        while searchLocation < haystack.length {
            let searchRange = NSRange(location: searchLocation, length: haystack.length - searchLocation)
            // Exact code units keep prefix and target lengths aligned with AX.
            // Canonically equivalent spellings can have different UTF-16 lengths.
            let found = haystack.range(of: needle, options: .literal, range: searchRange)
            guard found.location != NSNotFound else { break }
            if first == nil { first = found }
            count += 1
            searchLocation = found.location + 1
        }
        return (first, count)
    }
}
