// SPDX-License-Identifier: AGPL-3.0-only
import CoreGraphics
import Foundation

/// JPEG at the size models read best. Fixed: nothing on this machine should change what a bot sees.
struct ImageCaptureConfig: Equatable {
    var format = "jpg"
    var jpegQuality: CGFloat = 0.8
    var captureTimeout: TimeInterval = 5
    var scaleDownAfterMaxSize = true
    var discardBelowPixelCount = 64
    var maxDimension: CGFloat? = 1280
    static let defaults = ImageCaptureConfig()
    static var current: ImageCaptureConfig { defaults }
}
