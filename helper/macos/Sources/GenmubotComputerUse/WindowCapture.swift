// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import ScreenCaptureKit

struct WindowCapture {
    let windowID: CGWindowID
    let layer: Int
    let bounds: CGRect
    let image: CGImage?
    var imageConfig = ImageCaptureConfig.defaults

    /// Exact binding: the window the AX tree was walked from.
    static func resolve(for pid: pid_t, exactWindowID: CGWindowID?, capture: Bool = true) -> WindowCapture? {
        guard let exactWindowID,
              let infoList = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]]
        else {
            return nil
        }
        for info in infoList {
            guard
                let number = info[kCGWindowNumber as String] as? NSNumber, number.uint32Value == exactWindowID,
                let ownerPID = info[kCGWindowOwnerPID as String] as? pid_t, ownerPID == pid,
                let layer = info[kCGWindowLayer as String] as? Int,
                let boundsDictionary = info[kCGWindowBounds as String] as? NSDictionary,
                let bounds = CGRect(dictionaryRepresentation: boundsDictionary), !bounds.isEmpty
            else {
                continue
            }
            let config = capture ? ImageCaptureConfig.current : .defaults
            return WindowCapture(windowID: exactWindowID, layer: layer, bounds: bounds, image: capture ? captureImage(windowID: exactWindowID, bounds: bounds, config: config) : nil, imageConfig: config)
        }
        return nil
    }

    static func resolve(for pid: pid_t, titleHint: String?, capture: Bool = true) -> WindowCapture? {
        // On-screen windows first (front-to-back order is meaningful there);
        // fall back to every window of the pid so a window on another Space
        // still resolves instead of triggering the activate-and-raise recovery.
        resolve(for: pid, titleHint: titleHint, options: [.optionOnScreenOnly], capture: capture)
            ?? resolve(for: pid, titleHint: titleHint, options: [.optionAll], capture: capture)
    }

    private static func resolve(for pid: pid_t, titleHint: String?, options: CGWindowListOption, capture: Bool) -> WindowCapture? {
        guard let infoList = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
            return nil
        }

        let candidates = infoList.enumerated().compactMap { offset, info -> WindowCaptureCandidate? in
            guard
                let ownerPID = info[kCGWindowOwnerPID as String] as? pid_t,
                ownerPID == pid,
                let number = info[kCGWindowNumber as String] as? NSNumber,
                let layer = info[kCGWindowLayer as String] as? Int,
                let boundsDictionary = info[kCGWindowBounds as String] as? NSDictionary,
                let bounds = CGRect(dictionaryRepresentation: boundsDictionary)
            else {
                return nil
            }

            let title = info[kCGWindowName as String] as? String
            let area = Int(bounds.width * bounds.height)
            return WindowCaptureCandidate(
                windowID: CGWindowID(number.uint32Value),
                layer: layer,
                bounds: bounds,
                title: title,
                area: area,
                frontToBackIndex: offset
            )
        }

        guard let best = preferredWindowCaptureCandidate(candidates, titleHint: titleHint) else {
            return nil
        }

        let config = capture ? ImageCaptureConfig.current : .defaults
        let image = capture ? captureImage(windowID: best.windowID, bounds: best.bounds, config: config) : nil

        return WindowCapture(windowID: best.windowID, layer: best.layer, bounds: best.bounds, image: image, imageConfig: config)
    }

    /// WindowServer's hardware window capture first (any Space, covered or not,
    /// ~10-40ms), ScreenCaptureKit when it is unavailable.
    private static func captureImage(windowID: CGWindowID, bounds: CGRect, config: ImageCaptureConfig) -> CGImage? {
        if let image = TimingLog.measure("snapshot.capture_hw", { SkyLightSPI.shared.hardwareCaptureWindow(windowID) }) {
            return image
        }
        return TimingLog.measure("snapshot.capture_sck") { captureImageWithScreenCaptureKit(windowID: windowID, bounds: bounds, config: config) }
    }

    private static func captureImageWithScreenCaptureKit(windowID: CGWindowID, bounds: CGRect, config: ImageCaptureConfig) -> CGImage? {
        try? BlockingAsyncBridge.run(timeout: config.captureTimeout) {
            let shareableContent = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
            guard let window = shareableContent.windows.first(where: { $0.windowID == windowID }) else {
                return nil
            }

            let configuration = SCStreamConfiguration()
            let scaleFactor = bestEffortScaleFactor(for: bounds)
            let captureSize = window.frame.isEmpty ? bounds.size : window.frame.size
            configuration.width = max(1, Int(ceil(captureSize.width * scaleFactor)))
            configuration.height = max(1, Int(ceil(captureSize.height * scaleFactor)))
            configuration.showsCursor = false
            configuration.scalesToFit = false
            configuration.ignoreShadowsSingleWindow = true

            let filter = SCContentFilter(desktopIndependentWindow: window)
            return try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: configuration)
        }
    }

    private static func bestEffortScaleFactor(for bounds: CGRect) -> CGFloat {
        NSScreen.screens.first(where: { $0.frame.intersects(bounds) })?.backingScaleFactor
            ?? NSScreen.main?.backingScaleFactor
            ?? 1
    }

    func screenshotResult() -> ScreenshotEncodingResult {
        guard let image else { return ScreenshotEncodingResult(data: nil, note: nil) }
        return encodeScreenshot(for: image, config: imageConfig)
    }

}

struct WindowCaptureCandidate {
    let windowID: CGWindowID
    let layer: Int
    let bounds: CGRect
    let title: String?
    let area: Int
    let frontToBackIndex: Int
}

func preferredWindowCaptureCandidate(_ candidates: [WindowCaptureCandidate], titleHint: String?) -> WindowCaptureCandidate? {
    let usable = candidates
        .filter { $0.layer == 0 && $0.area >= 20_000 }
        .sorted { lhs, rhs in
            lhs.frontToBackIndex < rhs.frontToBackIndex
        }

    guard !usable.isEmpty else {
        return candidates.sorted { lhs, rhs in
            lhs.area > rhs.area
        }.first
    }

    guard let titleHint, !titleHint.isEmpty,
          let hinted = usable.first(where: { $0.title == titleHint })
    else {
        return usable.first
    }

    guard let frontmost = usable.first else {
        return hinted
    }

    if frontmost.windowID != hinted.windowID,
       frontmost.bounds.intersects(hinted.bounds)
    {
        return frontmost
    }

    return hinted
}

struct ScreenshotEncodingResult {
    let data: Data?
    let note: String?
}

func encodeScreenshot(for image: CGImage, config: ImageCaptureConfig) -> ScreenshotEncodingResult {
    func omitted(_ reason: String) -> ScreenshotEncodingResult { .init(data: nil, note: "Screenshot omitted: " + reason) }
    guard image.width > 0, image.height > 0 else { return omitted("invalid dimensions") }
    guard config.maxDimension.map({ $0.isFinite && $0 >= 1 && $0.rounded(.down) == $0 }) ?? true else {
        return omitted("invalid image configuration")
    }
    func isTiny(_ width: Int, _ height: Int) -> Bool {
        Double(width) * Double(height) < Double(config.discardBelowPixelCount)
    }
    if isTiny(image.width, image.height) {
        return omitted("\(image.width)×\(image.height) has fewer than \(config.discardBelowPixelCount) pixels")
    }
    let longEdge = CGFloat(max(image.width, image.height))
    if let maximum = config.maxDimension, longEdge > maximum, !config.scaleDownAfterMaxSize {
        return omitted("long edge \(Int(longEdge)) exceeds maxLongEdgePixels \(Int(maximum)); scaleDownAfterMaxSize is false")
    }
    func encode(_ image: CGImage) -> Data? {
        switch config.format {
        case "png": return pngData(for: image)
        case "jpg", "jpeg": return NSBitmapImageRep(cgImage: image).representation(using: .jpeg, properties: [.compressionFactor: config.jpegQuality])
        default: return nil
        }
    }
    let scale = min(1, (config.maxDimension ?? longEdge) / longEdge)
    let width = max(1, Int((CGFloat(image.width) * scale).rounded(.down)))
    let height = max(1, Int((CGFloat(image.height) * scale).rounded(.down)))
    if isTiny(width, height) {
        return omitted("resizing would fall below discardBelowPixelCount \(config.discardBelowPixelCount)")
    }
    guard let resized = scale == 1 ? image : resizedCGImage(image, scale: scale),
          let data = encode(resized) else { return omitted("\(config.format) encoding failed") }
    return .init(data: data, note: nil)
}

private func pngData(for image: CGImage) -> Data? {
    let bitmap = NSBitmapImageRep(cgImage: image)
    return bitmap.representation(using: .png, properties: [:])
}

private func resizedCGImage(_ image: CGImage, scale: CGFloat) -> CGImage? {
    let width = max(1, Int((CGFloat(image.width) * scale).rounded(.down)))
    let height = max(1, Int((CGFloat(image.height) * scale).rounded(.down)))
    let colorSpace = CGColorSpaceCreateDeviceRGB()
    let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue

    guard let context = CGContext(
        data: nil,
        width: width,
        height: height,
        bitsPerComponent: 8,
        bytesPerRow: 0,
        space: colorSpace,
        bitmapInfo: bitmapInfo
    ) else {
        return nil
    }

    context.interpolationQuality = .medium
    context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
    return context.makeImage()
}

private final class AsyncResultBox<T>: @unchecked Sendable {
    var result: Result<T, Error>?
}

enum BlockingAsyncBridge {
    static func run<T>(timeout: TimeInterval? = nil, _ operation: @escaping @Sendable () async throws -> T) throws -> T {
        let semaphore = DispatchSemaphore(value: 0)
        let resultBox = AsyncResultBox<T>()

        let task = Task.detached {
            do {
                resultBox.result = .success(try await operation())
            } catch {
                resultBox.result = .failure(error)
            }

            semaphore.signal()
        }

        guard waitForSignal(semaphore, timeout: timeout) else {
            task.cancel()
            throw ComputerUseError.message("ScreenCaptureKit screenshot task timed out after \(timeout ?? 0) seconds.")
        }

        return try resultBox.result?.get() ?? {
            throw ComputerUseError.message("ScreenCaptureKit screenshot task finished without producing a result.")
        }()
    }

    private static func waitForSignal(_ semaphore: DispatchSemaphore, timeout: TimeInterval?) -> Bool {
        let deadline = timeout.map { Date(timeIntervalSinceNow: $0) }

        if Thread.isMainThread {
            while semaphore.wait(timeout: .now()) == .timedOut {
                if let deadline, Date() >= deadline {
                    return false
                }

                RunLoop.current.run(mode: .default, before: Date(timeIntervalSinceNow: 0.01))
            }
            return true
        }

        if let timeout {
            return semaphore.wait(timeout: .now() + timeout) == .success
        }

        semaphore.wait()
        return true
    }
}
