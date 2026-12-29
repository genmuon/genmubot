// SPDX-License-Identifier: AGPL-3.0-only
import CoreAudio
import CoreMedia
import CoreVideo
import ScreenCaptureKit
import XCTest
@testable import GenmubotComputerUse

private extension OwnerStream.ImaAdpcm {
    static func decode(_ data: Data, channels: Int) -> [Int16] {
        guard (channels == 1 || channels == 2), data.count >= 4 * channels else { return [] }
        return data.withUnsafeBytes { raw -> [Int16] in
            let bytes = raw.bindMemory(to: UInt8.self)
            var pred = (0..<channels).map { c in
                Int16(bitPattern: UInt16(bytes[4 * c]) | (UInt16(bytes[4 * c + 1]) << 8))
            }
            var idx = (0..<channels).map { c in min(bytes[4 * c + 2], 88) }
            var out = pred
            out.reserveCapacity(channels + (bytes.count - 4 * channels) * 2)
            for i in (4 * channels)..<bytes.count {
                let packed = bytes[i]
                let hi = channels - 1
                out.append(decodeNibble(packed & 0x0F, predictor: &pred[0], stepIndex: &idx[0]))
                out.append(decodeNibble((packed >> 4) & 0x0F, predictor: &pred[hi], stepIndex: &idx[hi]))
            }
            return out
        }
    }

    private static func decodeNibble(_ nibble: UInt8, predictor: inout Int16, stepIndex: inout UInt8) -> Int16 {
        let step = stepTable[Int(stepIndex)]
        var delta = step >> 3
        if (nibble & 4) != 0 { delta += step }
        if (nibble & 2) != 0 { delta += step >> 1 }
        if (nibble & 1) != 0 { delta += step >> 2 }
        predictor = Int16(min(max(Int(predictor) + ((nibble & 8) != 0 ? -delta : delta), -32768), 32767))
        stepIndex = UInt8(min(max(Int(stepIndex) + indexTable[Int(nibble & 0x0F)], 0), 88))
        return predictor
    }
}

final class OwnerStreamTests: XCTestCase {
    func testAPictureIsFramedWithItsSizeKindAndTime() {
        let framed = OwnerStream.frame(Data([9, 8, 7]), key: true, hevc: true, width: 3840, height: 2160, micros: 5)
        XCTAssertEqual(Array(framed), [0, 0, 0, 3, 3, 0, 0x0f, 0x00, 0x08, 0x70, 0, 0, 0, 0, 0, 0, 0, 5, 9, 8, 7])
    }

    func testTheRateFallsOnSkipsAndClimbsBackAfterThreeCalmSeconds() {
        var rate = OwnerStream.Rate(bitrate: 10_000_000, ceiling: 11_000_000)
        rate.captures = 60
        rate.skipped = 10
        XCTAssertEqual(rate.second(), 8_000_000)
        for _ in 0..<2 {
            rate.captures = 60
            XCTAssertNil(rate.second())
        }
        rate.captures = 60
        XCTAssertEqual(rate.second(), 8_800_000)
        rate.captures = 0
        XCTAssertNil(rate.second(), "a still screen says nothing about the line")
    }

    func testOptionsStayInsideWhatTheDisplayAndTheLineCanTake() {
        let options = OwnerStream.Options(["codecs": ["hevc", "h264"], "fps": 500, "bitrate": 1, "long_edge": 99999], maximumFPS: 120)
        XCTAssertTrue(options.hevc)
        XCTAssertEqual(options.fps, 120)
        XCTAssertEqual(options.bitrate, 1_000_000)
        XCTAssertEqual(options.longEdge, 8192)
        XCTAssertFalse(options.audio)
    }

    func testOptionsParsesAudioFlagAndDefaultsToFalse() {
        let defaultOptions = OwnerStream.Options([:], maximumFPS: 60)
        XCTAssertFalse(defaultOptions.audio)

        let enabled = OwnerStream.Options(["audio": true], maximumFPS: 60)
        XCTAssertTrue(enabled.audio)

        let disabled = OwnerStream.Options(["audio": false], maximumFPS: 60)
        XCTAssertFalse(disabled.audio)
    }

    func testAnAudioPacketIsFramedWithExact18ByteHeader() {
        let payload = Data([0xAA, 0xBB, 0xCC, 0xDD])
        let micros: UInt64 = 0x0102_0304_0506_0708
        let framed = OwnerStream.audioFrame(
            payload,
            format: OwnerStream.audioFormatImaAdpcm,
            sampleRate: 48_000,
            channels: 2,
            micros: micros
        )
        XCTAssertEqual(framed.count, OwnerStream.header + payload.count)
        XCTAssertEqual(
            Array(framed),
            [
                0, 0, 0, 4,                             // payload length (u32 BE)
                OwnerStream.flagAudio,                  // flags = 4 (audio)
                OwnerStream.audioFormatImaAdpcm,        // audioFormat = 1 (IMA-ADPCM)
                0x01, 0xE0,                             // sampleRate / 100 = 480 (u16 BE)
                0x00, 0x02,                             // channels = 2 (u16 BE)
                0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, // micros (u64 BE)
                0xAA, 0xBB, 0xCC, 0xDD,                 // payload
            ]
        )
    }

    func testImaAdpcmRoundTripStereoAndMono48kHzSineWaves() {
        let sampleRate = 48_000.0

        // Stereo: 960 frames (20ms), distinct frequencies per channel.
        let stereoFrames = 960
        var stereoInput: [Int16] = []
        stereoInput.reserveCapacity(stereoFrames * 2)
        for i in 0..<stereoFrames {
            let t = Double(i) / sampleRate
            let left = Int16((sin(2.0 * .pi * 440.0 * t) * 20_000.0).rounded())
            let right = Int16((sin(2.0 * .pi * 880.0 * t) * 16_000.0).rounded())
            stereoInput.append(left)
            stereoInput.append(right)
        }

        let stereoEncoded = OwnerStream.ImaAdpcm.encode(samples: stereoInput, channels: 2)
        XCTAssertEqual(stereoEncoded.count, 8 + (stereoFrames - 1))
        let stereoDecoded = OwnerStream.ImaAdpcm.decode(stereoEncoded, channels: 2)
        XCTAssertEqual(stereoDecoded.count, stereoInput.count)
        XCTAssertEqual(stereoDecoded[0], stereoInput[0])
        XCTAssertEqual(stereoDecoded[1], stereoInput[1])

        let stereoRelRMS = relativeRMSError(reference: stereoInput, decoded: stereoDecoded)
        XCTAssertLessThan(stereoRelRMS, 0.05, "stereo IMA-ADPCM cold-start relative RMS error too high: \(stereoRelRMS)")
        let stereoSteadyRMS = relativeRMSError(
            reference: Array(stereoInput.dropFirst(32)),
            decoded: Array(stereoDecoded.dropFirst(32))
        )
        XCTAssertLessThan(stereoSteadyRMS, 0.015, "stereo IMA-ADPCM steady-state relative RMS error too high: \(stereoSteadyRMS)")

        // Mono: 961 frames (odd count -> exact nibble packing without padding sample).
        let monoFrames = 961
        var monoInput: [Int16] = []
        monoInput.reserveCapacity(monoFrames)
        for i in 0..<monoFrames {
            let t = Double(i) / sampleRate
            monoInput.append(Int16((sin(2.0 * .pi * 440.0 * t) * 20_000.0).rounded()))
        }

        let monoEncoded = OwnerStream.ImaAdpcm.encode(samples: monoInput, channels: 1)
        XCTAssertEqual(monoEncoded.count, 4 + (monoFrames / 2))
        let monoDecoded = OwnerStream.ImaAdpcm.decode(monoEncoded, channels: 1)
        XCTAssertEqual(monoDecoded.count, monoInput.count)
        XCTAssertEqual(monoDecoded[0], monoInput[0])

        let monoRelRMS = relativeRMSError(reference: monoInput, decoded: monoDecoded)
        XCTAssertLessThan(monoRelRMS, 0.05, "mono IMA-ADPCM cold-start relative RMS error too high: \(monoRelRMS)")
        let monoSteadyRMS = relativeRMSError(
            reference: Array(monoInput.dropFirst(16)),
            decoded: Array(monoDecoded.dropFirst(16))
        )
        XCTAssertLessThan(monoSteadyRMS, 0.015, "mono IMA-ADPCM steady-state relative RMS error too high: \(monoSteadyRMS)")

        // Mono even frame count: last byte has high nibble = 0, first N samples still match accurately.
        let monoEvenInput = Array(monoInput.prefix(960))
        let monoEvenEncoded = OwnerStream.ImaAdpcm.encode(samples: monoEvenInput, channels: 1)
        XCTAssertEqual(monoEvenEncoded.count, 4 + (960 / 2))
        XCTAssertEqual(monoEvenEncoded.last! >> 4, 0, "odd remaining mono sample pads high nibble with 0")
        let monoEvenDecoded = OwnerStream.ImaAdpcm.decode(monoEvenEncoded, channels: 1)
        XCTAssertEqual(monoEvenDecoded.count, 961)
        let monoEvenRelRMS = relativeRMSError(reference: monoEvenInput, decoded: Array(monoEvenDecoded.prefix(960)))
        XCTAssertLessThan(monoEvenRelRMS, 0.05)

        // Multi-packet state carry: packet 2 decodes independently even if packet 1 is dropped.
        var stepIndices: [UInt8] = [0, 0]
        _ = OwnerStream.ImaAdpcm.encode(samples: Array(stereoInput.prefix(960)), channels: 2, stepIndices: &stepIndices)
        let secondHalf = Array(stereoInput.suffix(960))
        let packet2 = OwnerStream.ImaAdpcm.encode(samples: secondHalf, channels: 2, stepIndices: &stepIndices)
        let packet2Decoded = OwnerStream.ImaAdpcm.decode(packet2, channels: 2)
        XCTAssertEqual(packet2Decoded.count, secondHalf.count)
        XCTAssertLessThan(relativeRMSError(reference: secondHalf, decoded: packet2Decoded), 0.015)
    }

    func testExtractPCMHandlesPlanarFloat32InterleavedFloat32AndInt16() throws {
        // 1. Float32 non-interleaved (planar) stereo — ScreenCaptureKit's native format.
        let leftFloats: [Float] = [-1.5, -1.0, 0.0, 0.5, 1.0, 1.5, .nan]
        let rightFloats: [Float] = [1.0, 0.25, -0.5, 0.0, -1.0, -2.0, .infinity]
        let planarSample = try makePlanarFloat32SampleBuffer(left: leftFloats, right: rightFloats, sampleRate: 48_000)
        let planar = try XCTUnwrap(OwnerStream.extractPCM(planarSample))
        XCTAssertEqual(planar.sampleRate, 48_000)
        XCTAssertEqual(planar.channels, 2)
        XCTAssertEqual(planar.samples, [
            Int16.min, Int16.max,
            Int16.min, 8192,
            0, -16384,
            16384, 0,
            Int16.max, Int16.min,
            Int16.max, Int16.min,
            0, 0,
        ])

        // 2. Float32 interleaved stereo.
        let interleavedFloats: [Float] = [0.5, -0.5, 1.0, -1.0]
        let interleavedFloatSample = try makeInterleavedSampleBuffer(
            bytes: interleavedFloats.withUnsafeBytes { Data($0) },
            frames: 2,
            channels: 2,
            sampleRate: 48_000,
            bitsPerChannel: 32,
            formatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked
        )
        let extractedFloat = try XCTUnwrap(OwnerStream.extractPCM(interleavedFloatSample))
        XCTAssertEqual(extractedFloat.sampleRate, 48_000)
        XCTAssertEqual(extractedFloat.channels, 2)
        XCTAssertEqual(extractedFloat.samples, [16384, -16384, Int16.max, Int16.min])

        // 3. Int16 interleaved stereo.
        let int16Input: [Int16] = [1234, -5678, Int16.max, Int16.min]
        let int16Sample = try makeInterleavedSampleBuffer(
            bytes: int16Input.withUnsafeBytes { Data($0) },
            frames: 2,
            channels: 2,
            sampleRate: 44_100,
            bitsPerChannel: 16,
            formatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked
        )
        let extractedInt16 = try XCTUnwrap(OwnerStream.extractPCM(int16Sample))
        XCTAssertEqual(extractedInt16.sampleRate, 44_100)
        XCTAssertEqual(extractedInt16.channels, 2)
        XCTAssertEqual(extractedInt16.samples, int16Input)
    }

    func testWriterDeliversAudioWithoutBlockingVideoSlot() {
        var fds: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
        defer { fds.forEach { close($0) } }
        let writer = OwnerStream.Writer(fd: fds[0])
        defer {
            writer.close()
            writer.join()
        }

        // Reserve video slot (simulating VideoToolbox encode in flight).
        XCTAssertTrue(writer.reserve())
        let audioPacket = OwnerStream.audioFrame(
            Data([1, 2, 3, 4]),
            format: OwnerStream.audioFormatImaAdpcm,
            sampleRate: 48_000,
            channels: 2,
            micros: 42
        )
        XCTAssertTrue(writer.sendAudio(audioPacket))
        // Video slot must still be reserved (not clobbered by audio).
        XCTAssertFalse(writer.reserve())

        var received = [UInt8](repeating: 0, count: audioPacket.count)
        XCTAssertEqual(recv(fds[1], &received, received.count, MSG_WAITALL), received.count)
        XCTAssertEqual(received, Array(audioPacket))

        writer.release()
        XCTAssertTrue(writer.reserve())
        writer.close()
        XCTAssertFalse(writer.sendAudio(audioPacket))
    }

    private func relativeRMSError(reference: [Int16], decoded: [Int16]) -> Double {
        precondition(reference.count == decoded.count && !reference.isEmpty)
        var sumSqErr = 0.0
        var sumSqRef = 0.0
        for i in 0..<reference.count {
            let ref = Double(reference[i])
            let err = ref - Double(decoded[i])
            sumSqErr += err * err
            sumSqRef += ref * ref
        }
        return sqrt(sumSqErr) / sqrt(sumSqRef)
    }

    private func makePlanarFloat32SampleBuffer(left: [Float], right: [Float], sampleRate: Double) throws -> CMSampleBuffer {
        let frames = min(left.count, right.count)
        var asbd = AudioStreamBasicDescription(
            mSampleRate: sampleRate,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked | kAudioFormatFlagIsNonInterleaved,
            mBytesPerPacket: 4,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4,
            mChannelsPerFrame: 2,
            mBitsPerChannel: 32,
            mReserved: 0
        )
        var formatDesc: CMAudioFormatDescription?
        XCTAssertEqual(CMAudioFormatDescriptionCreate(allocator: nil, asbd: &asbd, layoutSize: 0, layout: nil, magicCookieSize: 0, magicCookie: nil, extensions: nil, formatDescriptionOut: &formatDesc), noErr)
        let format = try XCTUnwrap(formatDesc)

        var sampleBuffer: CMSampleBuffer?
        var timing = CMSampleTimingInfo(
            duration: CMTime(value: 1, timescale: CMTimeScale(sampleRate)),
            presentationTimeStamp: CMTime(value: 1000, timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )
        XCTAssertEqual(CMSampleBufferCreate(
            allocator: nil,
            dataBuffer: nil,
            dataReady: false,
            makeDataReadyCallback: nil,
            refcon: nil,
            formatDescription: format,
            sampleCount: frames,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 0,
            sampleSizeArray: nil,
            sampleBufferOut: &sampleBuffer
        ), noErr)
        let sample = try XCTUnwrap(sampleBuffer)

        var leftCopy = left
        var rightCopy = right
        let byteSize = UInt32(frames * MemoryLayout<Float>.size)
        let ablList = AudioBufferList.allocate(maximumBuffers: 2)
        defer { free(ablList.unsafeMutablePointer) }
        leftCopy.withUnsafeMutableBytes { lBuf in
            rightCopy.withUnsafeMutableBytes { rBuf in
                ablList[0] = AudioBuffer(mNumberChannels: 1, mDataByteSize: byteSize, mData: lBuf.baseAddress)
                ablList[1] = AudioBuffer(mNumberChannels: 1, mDataByteSize: byteSize, mData: rBuf.baseAddress)
                let status = CMSampleBufferSetDataBufferFromAudioBufferList(
                    sample,
                    blockBufferAllocator: nil,
                    blockBufferMemoryAllocator: nil,
                    flags: 0,
                    bufferList: ablList.unsafePointer
                )
                XCTAssertEqual(status, noErr)
            }
        }
        return sample
    }

    private func makeInterleavedSampleBuffer(
        bytes: Data,
        frames: Int,
        channels: UInt32,
        sampleRate: Double,
        bitsPerChannel: UInt32,
        formatFlags: AudioFormatFlags
    ) throws -> CMSampleBuffer {
        let bytesPerFrame = channels * (bitsPerChannel / 8)
        var asbd = AudioStreamBasicDescription(
            mSampleRate: sampleRate,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: formatFlags,
            mBytesPerPacket: bytesPerFrame,
            mFramesPerPacket: 1,
            mBytesPerFrame: bytesPerFrame,
            mChannelsPerFrame: channels,
            mBitsPerChannel: bitsPerChannel,
            mReserved: 0
        )
        var formatDesc: CMAudioFormatDescription?
        XCTAssertEqual(CMAudioFormatDescriptionCreate(allocator: nil, asbd: &asbd, layoutSize: 0, layout: nil, magicCookieSize: 0, magicCookie: nil, extensions: nil, formatDescriptionOut: &formatDesc), noErr)
        let format = try XCTUnwrap(formatDesc)

        var sampleBuffer: CMSampleBuffer?
        var timing = CMSampleTimingInfo(
            duration: CMTime(value: 1, timescale: CMTimeScale(sampleRate)),
            presentationTimeStamp: CMTime(value: 2000, timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )
        XCTAssertEqual(CMSampleBufferCreate(
            allocator: nil,
            dataBuffer: nil,
            dataReady: false,
            makeDataReadyCallback: nil,
            refcon: nil,
            formatDescription: format,
            sampleCount: frames,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 0,
            sampleSizeArray: nil,
            sampleBufferOut: &sampleBuffer
        ), noErr)
        let sample = try XCTUnwrap(sampleBuffer)

        var mutableBytes = bytes
        let ablList = AudioBufferList.allocate(maximumBuffers: 1)
        defer { free(ablList.unsafeMutablePointer) }
        mutableBytes.withUnsafeMutableBytes { raw in
            ablList[0] = AudioBuffer(
                mNumberChannels: channels,
                mDataByteSize: UInt32(raw.count),
                mData: raw.baseAddress
            )
            let status = CMSampleBufferSetDataBufferFromAudioBufferList(
                sample,
                blockBufferAllocator: nil,
                blockBufferMemoryAllocator: nil,
                flags: 0,
                bufferList: ablList.unsafePointer
            )
            XCTAssertEqual(status, noErr)
        }
        return sample
    }

    func testOnlyOnePictureIsInFlightFromEncodingUntilWritten() {
        var fds: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
        defer { fds.forEach { close($0) } }
        let writer = OwnerStream.Writer(fd: fds[0])
        XCTAssertTrue(writer.reserve())
        XCTAssertFalse(writer.reserve(), "a capture while the first is still encoding is skipped")
        writer.release()
        XCTAssertTrue(writer.reserve(), "an encode that came to nothing frees the slot")
        writer.close()
        XCTAssertFalse(writer.reserve())
    }

    /// A screen that has gone still gives no picture after the one skipped, so that one goes out late.
    func testTheLastPictureOfAScreenThatGoesStillIsSentOnce() throws {
        var fds: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
        defer { fds.forEach { close($0) } }
        var patience = timeval(tv_sec: 5, tv_usec: 0)
        setsockopt(fds[1], SOL_SOCKET, SO_RCVTIMEO, &patience, socklen_t(MemoryLayout<timeval>.size))
        let writer = OwnerStream.Writer(fd: fds[0])
        defer {
            writer.close()
            writer.join()
        }
        let capture = OwnerStream.Capture(writer: writer, options: .init([:], maximumFPS: 60)) { GUISession(state: .unlocked) }
        /// The capture time of the next picture on the line.
        func nextPicture() throws -> UInt64 {
            var header = [UInt8](repeating: 0, count: OwnerStream.header)
            guard recv(fds[1], &header, header.count, MSG_WAITALL) == header.count else { throw POSIXError(.ETIMEDOUT) }
            var payload = [UInt8](repeating: 0, count: header[0..<4].reduce(0) { $0 << 8 | Int($1) })
            XCTAssertEqual(recv(fds[1], &payload, payload.count, MSG_WAITALL), payload.count)
            return header[10...].reduce(0) { $0 << 8 | UInt64($1) }
        }

        XCTAssertTrue(writer.reserve(), "a picture is on its way")
        capture.take(try screen(at: 1))
        capture.take(try screen(at: 2))
        capture.catchUp()
        XCTAssertFalse(writer.reserve(), "it still is")
        writer.release()
        capture.catchUp()
        XCTAssertEqual(try nextPicture(), 2)

        capture.catchUp()
        while !writer.reserve() { usleep(1000) }
        writer.release()
        capture.take(try screen(at: 3))
        XCTAssertEqual(try nextPicture(), 3, "the late picture went out once")
    }

    /// A picture of the screen as ScreenCaptureKit hands it over.
    private func screen(at micros: Int64) throws -> CMSampleBuffer {
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(nil, 640, 360, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, nil, &buffer)
        let image = try XCTUnwrap(buffer)
        var format: CMVideoFormatDescription?
        CMVideoFormatDescriptionCreateForImageBuffer(allocator: nil, imageBuffer: image, formatDescriptionOut: &format)
        var timing = CMSampleTimingInfo(
            duration: .invalid, presentationTimeStamp: CMTime(value: micros, timescale: 1_000_000), decodeTimeStamp: .invalid)
        var made: CMSampleBuffer?
        CMSampleBufferCreateReadyWithImageBuffer(
            allocator: nil, imageBuffer: image, formatDescription: try XCTUnwrap(format), sampleTiming: &timing, sampleBufferOut: &made)
        let sample = try XCTUnwrap(made)
        let attachments = try XCTUnwrap(CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: true) as? [NSMutableDictionary])
        attachments[0][SCStreamFrameInfo.status.rawValue] = SCFrameStatus.complete.rawValue
        return sample
    }

    /// The hardware encoder's first picture comes out as a key picture in Annex B, parameter
    /// sets first.
    func testTheHardwareEncoderWritesAKeyPictureInAnnexB() throws {
        for hevc in [false, true] {
            let done = expectation(description: "encoded")
            var out: (Data, Bool)?
            let encoder = try XCTUnwrap(OwnerStream.Encoder(width: 640, height: 360, hevc: hevc, fps: 60, bitrate: 4_000_000) { sample in
                out = sample.flatMap { OwnerStream.annexB($0, hevc: hevc) }
                done.fulfill()
            })
            var buffer: CVPixelBuffer?
            CVPixelBufferCreate(nil, 640, 360, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, nil, &buffer)
            let image = try XCTUnwrap(buffer)
            CVPixelBufferLockBaseAddress(image, [])
            for plane in 0..<2 {
                memset(CVPixelBufferGetBaseAddressOfPlane(image, plane), plane == 0 ? 0x80 : 0x40,
                       CVPixelBufferGetBytesPerRowOfPlane(image, plane) * CVPixelBufferGetHeightOfPlane(image, plane))
            }
            CVPixelBufferUnlockBaseAddress(image, [])
            encoder.encode(image, at: CMTime(value: 0, timescale: 60), key: true)
            wait(for: [done], timeout: 5)
            let (payload, key) = try XCTUnwrap(out)
            XCTAssertTrue(key)
            XCTAssertEqual(Array(payload.prefix(4)), [0, 0, 0, 1])
            // The first unit is a parameter set: HEVC VPS (type 32), H.264 SPS (type 7).
            let type = hevc ? (payload[4] >> 1) & 0x3f : payload[4] & 0x1f
            XCTAssertEqual(type, hevc ? 32 : 7)
        }
    }
}

final class OwnerStreamCaptureTests: XCTestCase {
    /// The real screen, where this run may record it: pictures come down the socket until it
    /// is closed, and then the stream ends.
    func testTheScreenStreamsUntilTheServerHangsUp() throws {
        try XCTSkipUnless(CGPreflightScreenCaptureAccess(), "needs Screen Recording")
        var pair: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &pair), 0)
        let ended = expectation(description: "ended")
        Thread.detachNewThread {
            OwnerStream.run(fd: pair[1], ["codecs": ["hevc"], "fps": 60], session: { GUISession(state: .unlocked) })
            ended.fulfill()
        }
        var header = [UInt8](repeating: 0, count: OwnerStream.header)
        XCTAssertEqual(recv(pair[0], &header, header.count, MSG_WAITALL), header.count)
        let length = header[0..<4].reduce(0) { $0 << 8 | Int($1) }
        let width = Int(header[6]) << 8 | Int(header[7])
        XCTAssertGreaterThan(length, 0)
        XCTAssertGreaterThan(width, 0)
        XCTAssertEqual(header[4] & 1, 1, "the first picture is a key picture")
        print("first picture", width, "wide,", length, "bytes, hevc", header[4] & 2 != 0)
        close(pair[0])
        wait(for: [ended], timeout: 10)
        close(pair[1])
    }
}
