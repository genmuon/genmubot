// SPDX-License-Identifier: AGPL-3.0-only
import AppKit
import CoreAudio
import CoreMedia
import Darwin
import Foundation
import ScreenCaptureKit
import VideoToolbox

/// The owner's screen as video: the main display at its own pixel size and refresh rate,
/// encoded by the hardware and written to the server's socket until it hangs up. Nothing is
/// kept on disk. A capture that arrives while the last picture is still being written is
/// skipped before it is encoded, so a slow line lowers the frame rate rather than queueing
/// latency or memory, and the bit rate follows it down and back up.
///
/// Each packet on the wire has an 18-byte big-endian header: payload length (u32), flags
/// (u8: bit 0 key, bit 1 HEVC, bit 2 audio), format (u8: 0 for video; for audio 0 = PCM
/// s16le, 1 = IMA-ADPCM), width or sampleRate/100 (u16), height or channels (u16), capture
/// time in microseconds (u64), followed by the payload. Video payloads are Annex B with
/// parameter sets ahead of every key picture. An empty video packet after a still second
/// keeps the line known to be alive.
enum OwnerStream {
    struct Options {
        var hevc: Bool
        var fps: Int
        var longEdge: Int?
        var bitrate: Int
        var ceiling: Int
        var display: String?
        var audio: Bool

        init(_ arguments: [String: Any], maximumFPS: Int) {
            let codecs = arguments["codecs"] as? [String] ?? ["h264"]
            hevc = codecs.contains("hevc")
            let asked = (arguments["fps"] as? NSNumber)?.intValue ?? maximumFPS
            fps = min(max(asked, 1), max(maximumFPS, 1))
            longEdge = (arguments["long_edge"] as? NSNumber)?.intValue.clamped(256, 8192)
            ceiling = ((arguments["bitrate_max"] as? NSNumber)?.intValue ?? 1_000_000_000).clamped(1_000_000, 1_000_000_000)
            bitrate = ((arguments["bitrate"] as? NSNumber)?.intValue ?? 20_000_000).clamped(1_000_000, ceiling)
            display = try? OwnerScreen.parseDisplayArgument(arguments["display"])
            audio = (arguments["audio"] as? Bool) ?? false
        }
    }

    static let header = 18
    static let flagAudio: UInt8 = 4
    static let audioFormatPcm: UInt8 = 0
    static let audioFormatImaAdpcm: UInt8 = 1

    static func frame(_ payload: Data, key: Bool, hevc: Bool, width: Int, height: Int, micros: UInt64) -> Data {
        var out = Data(capacity: header + payload.count)
        func put<T: FixedWidthInteger>(_ value: T) {
            withUnsafeBytes(of: value.bigEndian) { out.append(contentsOf: $0) }
        }
        put(UInt32(payload.count))
        out.append((key ? 1 : 0) | (hevc ? 2 : 0))
        out.append(0)
        put(UInt16(clamping: width))
        put(UInt16(clamping: height))
        put(micros)
        out.append(payload)
        return out
    }

    static func audioFrame(_ payload: Data, format: UInt8, sampleRate: Int, channels: Int, micros: UInt64) -> Data {
        var out = Data(capacity: header + payload.count)
        func put<T: FixedWidthInteger>(_ value: T) {
            withUnsafeBytes(of: value.bigEndian) { out.append(contentsOf: $0) }
        }
        put(UInt32(payload.count))
        out.append(flagAudio)
        out.append(format)
        put(UInt16(clamping: sampleRate / 100))
        put(UInt16(clamping: channels))
        put(micros)
        out.append(payload)
        return out
    }

    enum ImaAdpcm {
        static let stepTable: [Int] = [
            7, 8, 9, 10, 11, 12, 13, 14, 16, 17,
            19, 21, 23, 25, 28, 31, 34, 37, 41, 45,
            50, 55, 60, 66, 73, 80, 88, 97, 107, 118,
            130, 143, 157, 173, 190, 209, 230, 253, 279, 307,
            337, 371, 408, 449, 494, 544, 598, 658, 724, 796,
            876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066,
            2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358,
            5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899,
            15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
        ]

        static let indexTable: [Int] = [
            -1, -1, -1, -1, 2, 4, 6, 8,
            -1, -1, -1, -1, 2, 4, 6, 8,
        ]

        static func encode(samples: [Int16], channels: Int) -> Data {
            var stepIndices = [UInt8](repeating: 0, count: max(channels, 0))
            return encode(samples: samples, channels: channels, stepIndices: &stepIndices)
        }

        static func encode(samples: [Int16], channels: Int, stepIndices: inout [UInt8]) -> Data {
            guard channels == 1 || channels == 2 else { return Data() }
            let frames = samples.count / channels
            guard frames >= 1 else { return Data() }
            if stepIndices.count != channels {
                stepIndices = [UInt8](repeating: 0, count: channels)
            }

            let headerBytes = 4 * channels
            let bodyBytes = channels == 2 ? (frames - 1) : (frames / 2)
            var out = Data(capacity: headerBytes + bodyBytes)

            var predictors = [Int16](repeating: 0, count: channels)
            for c in 0..<channels {
                let initial = samples[c]
                predictors[c] = initial
                let idx = min(stepIndices[c], 88)
                stepIndices[c] = idx
                let raw = UInt16(bitPattern: initial)
                out.append(UInt8(truncatingIfNeeded: raw))
                out.append(UInt8(truncatingIfNeeded: raw >> 8))
                out.append(idx)
                out.append(0)
            }

            if channels == 2 {
                var predL = predictors[0]
                var idxL = stepIndices[0]
                var predR = predictors[1]
                var idxR = stepIndices[1]
                for frame in 1..<frames {
                    let base = frame * 2
                    let nL = encodeSample(samples[base], predictor: &predL, stepIndex: &idxL)
                    let nR = encodeSample(samples[base + 1], predictor: &predR, stepIndex: &idxR)
                    out.append((nL & 0x0F) | ((nR & 0x0F) << 4))
                }
                stepIndices[0] = idxL
                stepIndices[1] = idxR
            } else {
                var pred = predictors[0]
                var idx = stepIndices[0]
                var frame = 1
                while frame < frames {
                    let n0 = encodeSample(samples[frame], predictor: &pred, stepIndex: &idx)
                    let n1: UInt8
                    if frame + 1 < frames {
                        n1 = encodeSample(samples[frame + 1], predictor: &pred, stepIndex: &idx)
                    } else {
                        n1 = 0
                    }
                    out.append((n0 & 0x0F) | ((n1 & 0x0F) << 4))
                    frame += 2
                }
                stepIndices[0] = idx
            }

            return out
        }

        static func decode(_ data: Data, channels: Int) -> [Int16] {
            guard channels == 1 || channels == 2 else { return [] }
            let headerBytes = 4 * channels
            guard data.count >= headerBytes else { return [] }
            return data.withUnsafeBytes { raw -> [Int16] in
                let bytes = raw.bindMemory(to: UInt8.self)
                let bodyBytes = bytes.count - headerBytes
                if channels == 2 {
                    var predL = Int16(bitPattern: UInt16(bytes[0]) | (UInt16(bytes[1]) << 8))
                    var idxL = min(bytes[2], 88)
                    var predR = Int16(bitPattern: UInt16(bytes[4]) | (UInt16(bytes[5]) << 8))
                    var idxR = min(bytes[6], 88)

                    var out: [Int16] = []
                    out.reserveCapacity((1 + bodyBytes) * 2)
                    out.append(predL)
                    out.append(predR)
                    for i in headerBytes..<bytes.count {
                        let packed = bytes[i]
                        out.append(decodeNibble(packed & 0x0F, predictor: &predL, stepIndex: &idxL))
                        out.append(decodeNibble((packed >> 4) & 0x0F, predictor: &predR, stepIndex: &idxR))
                    }
                    return out
                } else {
                    var pred = Int16(bitPattern: UInt16(bytes[0]) | (UInt16(bytes[1]) << 8))
                    var idx = min(bytes[2], 88)

                    var out: [Int16] = []
                    out.reserveCapacity(1 + bodyBytes * 2)
                    out.append(pred)
                    for i in headerBytes..<bytes.count {
                        let packed = bytes[i]
                        out.append(decodeNibble(packed & 0x0F, predictor: &pred, stepIndex: &idx))
                        out.append(decodeNibble((packed >> 4) & 0x0F, predictor: &pred, stepIndex: &idx))
                    }
                    return out
                }
            }
        }

        @inline(__always)
        private static func encodeSample(_ sample: Int16, predictor: inout Int16, stepIndex: inout UInt8) -> UInt8 {
            var diff = Int(sample) - Int(predictor)
            var nibble: UInt8 = 0
            if diff < 0 {
                nibble = 8
                diff = -diff
            }
            let step = stepTable[Int(stepIndex)]
            var delta = step >> 3
            if diff >= step {
                nibble |= 4
                diff -= step
                delta += step
            }
            if diff >= (step >> 1) {
                nibble |= 2
                diff -= (step >> 1)
                delta += (step >> 1)
            }
            if diff >= (step >> 2) {
                nibble |= 1
                delta += (step >> 2)
            }
            var nextPred = Int(predictor) + ((nibble & 8) != 0 ? -delta : delta)
            nextPred = min(max(nextPred, -32768), 32767)
            predictor = Int16(nextPred)
            let nextIdx = min(max(Int(stepIndex) + indexTable[Int(nibble)], 0), 88)
            stepIndex = UInt8(nextIdx)
            return nibble
        }

        @inline(__always)
        private static func decodeNibble(_ nibble: UInt8, predictor: inout Int16, stepIndex: inout UInt8) -> Int16 {
            let step = stepTable[Int(stepIndex)]
            var delta = step >> 3
            if (nibble & 4) != 0 { delta += step }
            if (nibble & 2) != 0 { delta += step >> 1 }
            if (nibble & 1) != 0 { delta += step >> 2 }
            var nextPred = Int(predictor) + ((nibble & 8) != 0 ? -delta : delta)
            nextPred = min(max(nextPred, -32768), 32767)
            predictor = Int16(nextPred)
            let nextIdx = min(max(Int(stepIndex) + indexTable[Int(nibble & 0x0F)], 0), 88)
            stepIndex = UInt8(nextIdx)
            return predictor
        }
    }

    @inline(__always)
    private static func floatToInt16(_ value: Float) -> Int16 {
        guard value.isFinite else { return 0 }
        let clamped = min(max(value, -1.0), 1.0)
        if clamped >= 1.0 { return Int16.max }
        if clamped <= -1.0 { return Int16.min }
        return Int16((clamped * 32767.0).rounded())
    }

    /// Extracts interleaved Int16 PCM samples from a CoreMedia audio sample buffer.
    static func extractPCM(_ sample: CMSampleBuffer) -> (samples: [Int16], sampleRate: Int, channels: Int)? {
        guard CMSampleBufferDataIsReady(sample) else { return nil }
        let numFrames = CMSampleBufferGetNumSamples(sample)
        guard numFrames > 0,
              let formatDesc = CMSampleBufferGetFormatDescription(sample),
              let asbdPtr = CMAudioFormatDescriptionGetStreamBasicDescription(formatDesc) else {
            return nil
        }
        let asbd = asbdPtr.pointee
        guard asbd.mFormatID == kAudioFormatLinearPCM,
              (asbd.mFormatFlags & kAudioFormatFlagIsBigEndian) == 0,
              asbd.mSampleRate.isFinite, asbd.mSampleRate > 0,
              asbd.mChannelsPerFrame > 0 else {
            return nil
        }

        let sampleRate = Int(asbd.mSampleRate.rounded())
        let rawChannels = Int(asbd.mChannelsPerFrame)
        let channels = min(rawChannels, 2)
        let isFloat = (asbd.mFormatFlags & kAudioFormatFlagIsFloat) != 0
        let isSignedInt = (asbd.mFormatFlags & kAudioFormatFlagIsSignedInteger) != 0
        let isNonInterleaved = (asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0
        let bitsPerChannel = asbd.mBitsPerChannel

        var neededSize = 0
        let sizeStatus = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sample,
            bufferListSizeNeededOut: &neededSize,
            bufferListOut: nil,
            bufferListSize: 0,
            blockBufferAllocator: nil,
            blockBufferMemoryAllocator: nil,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            blockBufferOut: nil
        )
        guard sizeStatus == noErr, neededSize >= MemoryLayout<AudioBufferList>.size else { return nil }

        let rawMemory = UnsafeMutableRawPointer.allocate(
            byteCount: neededSize,
            alignment: MemoryLayout<AudioBufferList>.alignment
        )
        defer { rawMemory.deallocate() }
        let ablPtr = rawMemory.bindMemory(to: AudioBufferList.self, capacity: 1)

        var blockBuffer: CMBlockBuffer?
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sample,
            bufferListSizeNeededOut: nil,
            bufferListOut: ablPtr,
            bufferListSize: neededSize,
            blockBufferAllocator: nil,
            blockBufferMemoryAllocator: nil,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            blockBufferOut: &blockBuffer
        )
        guard status == noErr else { return nil }

        let samples: [Int16] = withExtendedLifetime(blockBuffer) {
            let buffers = UnsafeMutableAudioBufferListPointer(ablPtr)
            var out: [Int16] = []

            if isFloat && bitsPerChannel == 32 && isNonInterleaved {
                guard buffers.count >= channels else { return [] }
                if channels == 1 {
                    guard let ptr0 = buffers[0].mData else { return [] }
                    let count = min(numFrames, Int(buffers[0].mDataByteSize) / MemoryLayout<Float>.size)
                    guard count > 0 else { return [] }
                    let ch0 = ptr0.assumingMemoryBound(to: Float.self)
                    out.reserveCapacity(count)
                    for i in 0..<count {
                        out.append(floatToInt16(ch0[i]))
                    }
                } else {
                    guard let ptr0 = buffers[0].mData, let ptr1 = buffers[1].mData else { return [] }
                    let count0 = Int(buffers[0].mDataByteSize) / MemoryLayout<Float>.size
                    let count1 = Int(buffers[1].mDataByteSize) / MemoryLayout<Float>.size
                    let count = min(numFrames, min(count0, count1))
                    guard count > 0 else { return [] }
                    let ch0 = ptr0.assumingMemoryBound(to: Float.self)
                    let ch1 = ptr1.assumingMemoryBound(to: Float.self)
                    out.reserveCapacity(count * 2)
                    for i in 0..<count {
                        out.append(floatToInt16(ch0[i]))
                        out.append(floatToInt16(ch1[i]))
                    }
                }
            } else if isFloat && bitsPerChannel == 32 && !isNonInterleaved {
                guard buffers.count >= 1, let ptr = buffers[0].mData else { return [] }
                let totalFloats = Int(buffers[0].mDataByteSize) / MemoryLayout<Float>.size
                let count = min(numFrames, totalFloats / rawChannels)
                guard count > 0 else { return [] }
                let src = ptr.assumingMemoryBound(to: Float.self)
                out.reserveCapacity(count * channels)
                if rawChannels == channels {
                    for i in 0..<(count * channels) {
                        out.append(floatToInt16(src[i]))
                    }
                } else {
                    for frame in 0..<count {
                        let base = frame * rawChannels
                        for c in 0..<channels {
                            out.append(floatToInt16(src[base + c]))
                        }
                    }
                }
            } else if isSignedInt && bitsPerChannel == 16 && !isNonInterleaved {
                guard buffers.count >= 1, let ptr = buffers[0].mData else { return [] }
                let totalSamples = Int(buffers[0].mDataByteSize) / MemoryLayout<Int16>.size
                let count = min(numFrames, totalSamples / rawChannels)
                guard count > 0 else { return [] }
                let src = ptr.assumingMemoryBound(to: Int16.self)
                out.reserveCapacity(count * channels)
                if rawChannels == channels {
                    out.append(contentsOf: UnsafeBufferPointer(start: src, count: count * channels))
                } else {
                    for frame in 0..<count {
                        let base = frame * rawChannels
                        for c in 0..<channels {
                            out.append(src[base + c])
                        }
                    }
                }
            } else if isSignedInt && bitsPerChannel == 16 && isNonInterleaved {
                guard buffers.count >= channels else { return [] }
                if channels == 1 {
                    guard let ptr0 = buffers[0].mData else { return [] }
                    let count = min(numFrames, Int(buffers[0].mDataByteSize) / MemoryLayout<Int16>.size)
                    guard count > 0 else { return [] }
                    let ch0 = ptr0.assumingMemoryBound(to: Int16.self)
                    out.append(contentsOf: UnsafeBufferPointer(start: ch0, count: count))
                } else {
                    guard let ptr0 = buffers[0].mData, let ptr1 = buffers[1].mData else { return [] }
                    let count0 = Int(buffers[0].mDataByteSize) / MemoryLayout<Int16>.size
                    let count1 = Int(buffers[1].mDataByteSize) / MemoryLayout<Int16>.size
                    let count = min(numFrames, min(count0, count1))
                    guard count > 0 else { return [] }
                    let ch0 = ptr0.assumingMemoryBound(to: Int16.self)
                    let ch1 = ptr1.assumingMemoryBound(to: Int16.self)
                    out.reserveCapacity(count * 2)
                    for i in 0..<count {
                        out.append(ch0[i])
                        out.append(ch1[i])
                    }
                }
            }

            return out
        }

        guard !samples.isEmpty else { return nil }
        return (samples, sampleRate, channels)
    }

    /// Length-prefixed NAL units as VideoToolbox writes them, as Annex B.
    static func annexB(_ sample: CMSampleBuffer, hevc: Bool) -> (Data, Bool)? {
        guard let block = CMSampleBufferGetDataBuffer(sample) else { return nil }
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[CFString: Any]]
        let key = attachments?.first?[kCMSampleAttachmentKey_NotSync] as? Bool != true
        var out = Data()
        let start: [UInt8] = [0, 0, 0, 1]
        if key, let format = CMSampleBufferGetFormatDescription(sample) {
            var count = 0
            let counted = hevc
                ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(format, parameterSetIndex: 0, parameterSetPointerOut: nil, parameterSetSizeOut: nil, parameterSetCountOut: &count, nalUnitHeaderLengthOut: nil)
                : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, parameterSetIndex: 0, parameterSetPointerOut: nil, parameterSetSizeOut: nil, parameterSetCountOut: &count, nalUnitHeaderLengthOut: nil)
            guard counted == noErr else { return nil }
            for index in 0..<count {
                var pointer: UnsafePointer<UInt8>?
                var size = 0
                let got = hevc
                    ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(format, parameterSetIndex: index, parameterSetPointerOut: &pointer, parameterSetSizeOut: &size, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil)
                    : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, parameterSetIndex: index, parameterSetPointerOut: &pointer, parameterSetSizeOut: &size, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil)
                guard got == noErr, let pointer else { return nil }
                out.append(contentsOf: start)
                out.append(pointer, count: size)
            }
        }
        let length = CMBlockBufferGetDataLength(block)
        guard length > 0 else { return nil }
        let contiguous: Data
        if CMBlockBufferIsRangeContiguous(block, atOffset: 0, length: length) {
            var pointer: UnsafeMutablePointer<CChar>?
            guard CMBlockBufferGetDataPointer(block, atOffset: 0, lengthAtOffsetOut: nil, totalLengthOut: nil, dataPointerOut: &pointer) == noErr,
                  let pointer else { return nil }
            contiguous = Data(bytes: pointer, count: length)
        } else {
            var copy = Data(count: length)
            let copied = copy.withUnsafeMutableBytes {
                CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: $0.baseAddress!)
            }
            guard copied == noErr else { return nil }
            contiguous = copy
        }
        var at = 0
        while at + 4 <= contiguous.count {
            let size = contiguous[at..<at + 4].reduce(0) { $0 << 8 | Int($1) }
            guard size > 0, at + 4 + size <= contiguous.count else { return nil }
            out.append(contentsOf: start)
            out.append(contiguous[(at + 4)..<(at + 4 + size)])
            at += 4 + size
        }
        return (out, key)
    }

    /// Follows the line: down a fifth when more than one capture in ten had to be skipped in
    /// the last second, up a tenth after three seconds without a skip.
    struct Rate {
        var bitrate: Int
        let ceiling: Int
        var captures = 0
        var skipped = 0
        var calm = 0

        mutating func second() -> Int? {
            defer { captures = 0; skipped = 0 }
            guard captures > 0 else { return nil }
            if skipped * 10 > captures {
                calm = 0
                let lower = max(1_000_000, bitrate * 4 / 5)
                guard lower != bitrate else { return nil }
                bitrate = lower
                return bitrate
            }
            calm = skipped == 0 ? calm + 1 : 0
            guard calm >= 3, bitrate < ceiling else { return nil }
            calm = 0
            bitrate = min(ceiling, bitrate + max(bitrate / 10, 500_000))
            return bitrate
        }
    }

    final class Encoder {
        let session: VTCompressionSession
        let hevc: Bool
        let width: Int
        let height: Int

        /// Hardware only: a software encoder at this size would take the Mac with it.
        init?(width: Int, height: Int, hevc: Bool, fps: Int, bitrate: Int,
              output: @escaping (CMSampleBuffer?) -> Void) {
            let specification = [
                kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: true,
                kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true,
            ] as CFDictionary
            var made: VTCompressionSession?
            let status = VTCompressionSessionCreate(
                allocator: nil, width: Int32(width), height: Int32(height),
                codecType: hevc ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264,
                encoderSpecification: specification, imageBufferAttributes: nil,
                compressedDataAllocator: nil, outputCallback: nil, refcon: nil,
                compressionSessionOut: &made)
            guard status == noErr, let made else { return nil }
            session = made
            self.hevc = hevc
            self.width = width
            self.height = height
            let set = { (key: CFString, value: CFTypeRef) in _ = VTSessionSetProperty(made, key: key, value: value) }
            set(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue)
            set(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse)
            set(kVTCompressionPropertyKey_ProfileLevel, hevc ? kVTProfileLevel_HEVC_Main_AutoLevel : kVTProfileLevel_H264_High_AutoLevel)
            set(kVTCompressionPropertyKey_ExpectedFrameRate, fps as CFNumber)
            // A lost picture can't happen on these lines; this only bounds how long a viewer
            // that joins a still screen waits for nothing.
            set(kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, 10 as CFNumber)
            set(kVTCompressionPropertyKey_ColorPrimaries, kCVImageBufferColorPrimaries_ITU_R_709_2)
            set(kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_ITU_R_709_2)
            set(kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_709_2)
            self.output = output
            rate(bitrate)
            VTCompressionSessionPrepareToEncodeFrames(made)
        }

        /// Called once per picture handed in, with nothing when it came to nothing.
        private let output: (CMSampleBuffer?) -> Void

        func rate(_ bitrate: Int) {
            _ = VTSessionSetProperty(session, key: kVTCompressionPropertyKey_AverageBitRate, value: bitrate as CFNumber)
            // Bytes in one second, so a key picture can't flood the line.
            let limit = [bitrate * 3 / 16, 1] as CFArray
            _ = VTSessionSetProperty(session, key: kVTCompressionPropertyKey_DataRateLimits, value: limit)
        }

        func encode(_ image: CVImageBuffer, at time: CMTime, key: Bool) {
            let properties = key ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil
            let output = self.output
            let status = VTCompressionSessionEncodeFrame(session, imageBuffer: image, presentationTimeStamp: time,
                                                         duration: .invalid, frameProperties: properties,
                                                         infoFlagsOut: nil) { status, _, sample in
                output(status == noErr ? sample : nil)
            }
            if status != noErr { output(nil) }
        }

        deinit {
            VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid)
            VTCompressionSessionInvalidate(session)
        }
    }

    /// One picture in flight at most, from encoding until written: a capture meanwhile is skipped.
    /// Audio packets use a small bounded side queue so they are dropped when busy and never stall video.
    final class Writer {
        private static let maxAudioPending = 4

        private let fd: Int32
        private let lock = NSCondition()
        private let workers = DispatchGroup()
        private var pending: Data?
        private var audioPending: [Data] = []
        private var reserved = false
        private var closed = false
        private var shutdownDone = false
        private var sent = Date()

        var isClosed: Bool {
            lock.lock()
            defer { lock.unlock() }
            return closed
        }

        init(fd: Int32) {
            self.fd = fd
            var size: Int32 = 1 << 20
            setsockopt(fd, SOL_SOCKET, SO_SNDBUF, &size, socklen_t(MemoryLayout<Int32>.size))
            var quiet: Int32 = 1
            setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &quiet, socklen_t(MemoryLayout<Int32>.size))
            track { [self] in drain() }
        }

        func track(_ body: @escaping () -> Void) {
            workers.enter()
            Thread.detachNewThread { [workers] in
                defer { workers.leave() }
                body()
            }
        }

        func join() {
            workers.wait()
        }

        /// Takes the slot for a picture about to be encoded; false while one is in flight.
        func reserve() -> Bool {
            lock.lock()
            defer { lock.unlock() }
            guard pending == nil, !reserved, !closed else { return false }
            reserved = true
            return true
        }

        func release() {
            lock.lock()
            reserved = false
            lock.unlock()
        }

        func send(_ data: Data) {
            lock.lock()
            reserved = false
            pending = data
            lock.signal()
            lock.unlock()
        }

        /// Queues an audio packet if the writer is not busy; drops and returns false otherwise.
        @discardableResult
        func sendAudio(_ data: Data) -> Bool {
            lock.lock()
            defer { lock.unlock() }
            guard !closed, audioPending.count < Self.maxAudioPending else { return false }
            audioPending.append(data)
            lock.signal()
            return true
        }

        /// An empty picture after a still second, so the viewer knows the line is alive.
        func heartbeat() {
            lock.lock()
            if pending == nil, audioPending.isEmpty, !reserved, !closed, Date().timeIntervalSince(sent) >= 1 {
                pending = OwnerStream.frame(Data(), key: false, hevc: false, width: 0, height: 0, micros: 0)
                lock.signal()
            }
            lock.unlock()
        }

        func close() {
            lock.lock()
            closed = true
            audioPending.removeAll()
            let shouldShutdown = !shutdownDone
            shutdownDone = true
            lock.broadcast()
            lock.unlock()
            if shouldShutdown {
                _ = Darwin.shutdown(fd, SHUT_RDWR)
            }
        }

        func wait() {
            lock.lock()
            while !closed { lock.wait() }
            lock.unlock()
        }

        private func drain() {
            while true {
                lock.lock()
                while pending == nil && audioPending.isEmpty && !closed { lock.wait() }
                if closed { lock.broadcast(); lock.unlock(); return }
                let isVideo: Bool
                let data: Data
                if let video = pending {
                    isVideo = true
                    data = video
                } else {
                    isVideo = false
                    data = audioPending.removeFirst()
                }
                lock.unlock()
                let ok = data.withUnsafeBytes { bytes -> Bool in
                    var offset = 0
                    while offset < bytes.count {
                        let sent = write(fd, bytes.baseAddress! + offset, bytes.count - offset)
                        if sent < 0 && errno == EINTR { continue }
                        guard sent > 0 else { return false }
                        offset += sent
                    }
                    return true
                }
                lock.lock()
                if isVideo { pending = nil }
                sent = Date()
                if !ok { closed = true }
                lock.broadcast()
                lock.unlock()
            }
        }
    }

    final class Capture: NSObject, SCStreamOutput, SCStreamDelegate {
        let writer: Writer
        let options: Options
        let session: () -> GUISession
        var encoder: Encoder?
        var rate: Rate
        var second = Date()
        var key = true
        let lock = NSLock()
        // Accessed only on the serial audio sampleHandlerQueue.
        private var audioStepIndices: [UInt8] = [0, 0]
        // Failed audio-enabled SCStream discarded during video-only fallback.
        private weak var ignoredStream: SCStream?

        init(writer: Writer, options: Options, session: @escaping () -> GUISession) {
            self.writer = writer
            self.options = options
            self.session = session
            rate = Rate(bitrate: options.bitrate, ceiling: options.ceiling)
        }

        func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
            switch type {
            case .screen:
                autoreleasepool { take(sample) }
            case .audio:
                autoreleasepool { takeAudio(sample) }
            default:
                break
            }
        }

        func setIgnoredStream(_ stream: SCStream?) {
            lock.lock()
            ignoredStream = stream
            lock.unlock()
        }

        func stream(_ stream: SCStream, didStopWithError error: Error) {
            lock.lock()
            let ignored = ignoredStream === stream
            lock.unlock()
            if !ignored {
                writer.close()
            }
        }

        private func takeAudio(_ sample: CMSampleBuffer) {
            guard !writer.isClosed else { return }
            if (try? requireUsableComputerUseSession(session())) == nil {
                writer.close()
                return
            }
            guard let pcm = OwnerStream.extractPCM(sample) else { return }
            let encoded = OwnerStream.ImaAdpcm.encode(
                samples: pcm.samples,
                channels: pcm.channels,
                stepIndices: &audioStepIndices
            )
            guard !encoded.isEmpty else { return }
            let seconds = CMSampleBufferGetPresentationTimeStamp(sample).seconds
            let micros = seconds.isFinite && seconds > 0 ? UInt64(seconds * 1_000_000) : 0
            let packet = OwnerStream.audioFrame(
                encoded,
                format: OwnerStream.audioFormatImaAdpcm,
                sampleRate: pcm.sampleRate,
                channels: pcm.channels,
                micros: micros
            )
            _ = writer.sendAudio(packet)
        }

        private func take(_ sample: CMSampleBuffer) {
            guard let infos = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
                  let raw = infos.first?[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete,
                  let image = CMSampleBufferGetImageBuffer(sample) else { return }
            lock.lock()
            defer { lock.unlock() }
            if (try? requireUsableComputerUseSession(session())) == nil {
                writer.close()
                return
            }
            if Date().timeIntervalSince(second) >= 1 {
                second = Date()
                if let changed = rate.second() { encoder?.rate(changed) }
            }
            rate.captures += 1
            if !writer.reserve() {
                rate.skipped += 1
                return
            }
            let (width, height) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image))
            if encoder?.width != width || encoder?.height != height {
                let writer = self.writer
                // HEVC where the viewer reads it and this Mac encodes it, else H.264.
                encoder = (options.hevc ? [true, false] : [false]).lazy.compactMap { hevc in
                    Encoder(width: width, height: height, hevc: hevc, fps: self.options.fps, bitrate: self.rate.bitrate) { sample in
                        guard let sample, let (payload, key) = OwnerStream.annexB(sample, hevc: hevc) else { return writer.release() }
                        let seconds = CMSampleBufferGetPresentationTimeStamp(sample).seconds
                        let micros = seconds.isFinite && seconds > 0 ? UInt64(seconds * 1_000_000) : 0
                        writer.send(OwnerStream.frame(payload, key: key, hevc: hevc, width: width, height: height, micros: micros))
                    }
                }.first
                key = true
                guard encoder != nil else { writer.close(); return }
            }
            encoder?.encode(image, at: CMSampleBufferGetPresentationTimeStamp(sample), key: key)
            key = false
        }
    }

    /// Runs until the server hangs up, the Mac locks, or capture stops.
    static func run(fd: Int32, _ arguments: [String: Any], session: @escaping () -> GUISession = GUISession.current) {
        let writer = Writer(fd: fd)
        defer {
            writer.close()
            writer.join()
        }
        do {
            try requireUsableComputerUseSession(session())
            let content = try BlockingAsyncBridge.run(timeout: 10) {
                try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
            }
            let targetID = try OwnerScreen.resolveDisplayID(
                arguments["display"],
                activeIDs: content.displays.map(\.displayID),
                mainID: CGMainDisplayID()
            )
            guard let display = content.displays.first(where: { $0.displayID == targetID }) else { return }
            let mode = CGDisplayCopyDisplayMode(display.displayID)
            let refresh = mode.map { Int($0.refreshRate.rounded()) } ?? 0
            let options = Options(arguments, maximumFPS: refresh > 0 ? refresh : 60)
            var (width, height) = (mode?.pixelWidth ?? display.width, mode?.pixelHeight ?? display.height)
            if let edge = options.longEdge, max(width, height) > edge {
                let scale = Double(edge) / Double(max(width, height))
                (width, height) = (Int(Double(width) * scale), Int(Double(height) * scale))
            }
            let configuration = SCStreamConfiguration()
            // Even sizes: 4:2:0 halves both.
            configuration.width = width & ~1
            configuration.height = height & ~1
            configuration.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(options.fps))
            configuration.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
            configuration.colorMatrix = CGDisplayStream.yCbCrMatrix_ITU_R_709_2
            configuration.colorSpaceName = CGColorSpace.sRGB
            configuration.showsCursor = true
            configuration.queueDepth = 4
            let capture = Capture(writer: writer, options: options, session: session)
            let queue = DispatchQueue(label: "owner-stream")
            let stream: SCStream
            if options.audio {
                configuration.capturesAudio = true
                configuration.sampleRate = 48_000
                configuration.channelCount = 2
                configuration.excludesCurrentProcessAudio = true
                let candidate = SCStream(
                    filter: SCContentFilter(display: display, excludingWindows: []),
                    configuration: configuration,
                    delegate: capture
                )
                capture.setIgnoredStream(candidate)
                do {
                    try candidate.addStreamOutput(capture, type: .screen, sampleHandlerQueue: queue)
                    let audioQueue = DispatchQueue(label: "owner-stream-audio")
                    try candidate.addStreamOutput(capture, type: .audio, sampleHandlerQueue: audioQueue)
                    try BlockingAsyncBridge.run(timeout: 10) { try await candidate.startCapture() }
                    capture.setIgnoredStream(nil)
                    stream = candidate
                } catch {
                    fputs("owner-stream: audio capture failed, falling back to video-only: \(error)\n", stderr)
                    configuration.capturesAudio = false
                    let videoOnly = SCStream(
                        filter: SCContentFilter(display: display, excludingWindows: []),
                        configuration: configuration,
                        delegate: capture
                    )
                    try videoOnly.addStreamOutput(capture, type: .screen, sampleHandlerQueue: queue)
                    try BlockingAsyncBridge.run(timeout: 10) { try await videoOnly.startCapture() }
                    stream = videoOnly
                }
            } else {
                let videoOnly = SCStream(
                    filter: SCContentFilter(display: display, excludingWindows: []),
                    configuration: configuration,
                    delegate: capture
                )
                try videoOnly.addStreamOutput(capture, type: .screen, sampleHandlerQueue: queue)
                try BlockingAsyncBridge.run(timeout: 10) { try await videoOnly.startCapture() }
                stream = videoOnly
            }
            // The server hanging up shows only as a failed write; a still screen writes
            // nothing, so ask the socket and session state too.
            writer.track {
                var byte: UInt8 = 0
                while !writer.isClosed {
                    var peer = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
                    if poll(&peer, 1, 1000) > 0, recv(fd, &byte, 1, MSG_PEEK | MSG_DONTWAIT) <= 0 {
                        writer.close()
                        break
                    }
                    if (try? requireUsableComputerUseSession(session())) == nil {
                        writer.close()
                        break
                    }
                    writer.heartbeat()
                }
            }
            writer.wait()
            try? BlockingAsyncBridge.run(timeout: 5) { try await stream.stopCapture() }
            capture.lock.lock()
            capture.encoder = nil
            capture.lock.unlock()
        } catch {
            return
        }
    }
}

extension Int {
    func clamped(_ low: Int, _ high: Int) -> Int { Swift.min(Swift.max(self, low), high) }
}
