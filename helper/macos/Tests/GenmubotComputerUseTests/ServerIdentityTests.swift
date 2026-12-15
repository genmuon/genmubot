// SPDX-License-Identifier: AGPL-3.0-only
import CryptoKit
import Darwin
import Foundation
import Security
import XCTest
@testable import GenmubotComputerUse

final class ServerIdentityTests: XCTestCase {
    private final class Fixture {
        let root: URL
        let key = Curve25519.Signing.PrivateKey()
        let backup = Curve25519.Signing.PrivateKey()
        let version = "0.6.64"
        var executable: URL { root.appendingPathComponent("updates/backend-0.6.64-2/genmubot") }
        var bytes = Data("synthetic backend".utf8)
        init(root: URL = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)) throws {
            self.root = root
            try FileManager.default.createDirectory(at: executable.deletingLastPathComponent(), withIntermediateDirectories: true)
        }
        deinit { try? FileManager.default.removeItem(at: root) }

        func config() -> [String: Any] {
            func pem(_ key: Curve25519.Signing.PublicKey) -> String {
                let prefix = Data([0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00])
                return "-----BEGIN PUBLIC KEY-----\n\((prefix + key.rawRepresentation).base64EncodedString())\n-----END PUBLIC KEY-----\n"
            }
            return ["feedUrl": "https://updates.example.test/desktop/stable/latest.json",
                    "manifestPublicKey": pem(key.publicKey), "backupPublicKey": pem(backup.publicKey), "certificateSubject": NSNull()]
        }

        func manifest() -> [String: Any] {
            ["channel": "stable", "kind": "backend", "base": version, "build": 2,
             "darwin-aarch64": ["url": "https://updates.example.test/desktop/stable/v0.6.64/backend-2/genmubot",
                                "size": bytes.count, "sha256": SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()]]
        }

        func approve(config: [String: Any]? = nil, manifest: [String: Any]? = nil,
                     signing: Curve25519.Signing.PrivateKey? = nil, version: String? = nil,
                     path: URL? = nil, selected: URL? = nil, rawManifest: Data? = nil) throws -> HotBackend? {
            let data = try rawManifest ?? JSONSerialization.data(withJSONObject: manifest ?? self.manifest(), options: .sortedKeys)
            try data.write(to: executable.deletingLastPathComponent().appendingPathComponent("hot.json"))
            try (try (signing ?? key).signature(for: data)).base64EncodedString().write(
                to: executable.deletingLastPathComponent().appendingPathComponent("hot.json.sig"), atomically: true, encoding: .utf8)
            try bytes.write(to: executable)
            return HotBackend(config: try JSONSerialization.data(withJSONObject: config ?? self.config()),
                              version: version ?? self.version, executable: path ?? executable, selected: selected ?? executable)
        }
    }

    private func canonical(_ url: URL) throws -> URL {
        let path = try XCTUnwrap(realpath(url.path, nil))
        defer { free(path) }
        return URL(fileURLWithPath: String(cString: path))
    }

    func testSystemPathAliasesIdentifyTheSameApprovedUpdate() throws {
        let fixture = try Fixture(root: URL(fileURLWithPath: "/var/tmp/genmubot-identity-\(UUID().uuidString)"))
        XCTAssertNotNil(try fixture.approve())
        let resolved = fixture.executable.resolvingSymlinksInPath()
        let selected = try canonical(fixture.executable)
        XCTAssertTrue(selected.path.hasPrefix("/private/var/"))
        XCTAssertTrue(resolved.path.hasPrefix("/var/"))
        XCTAssertNotEqual(selected, resolved)
        for executable in [selected, resolved] {
            for selection in [selected, resolved] {
                XCTAssertNotNil(try fixture.approve(path: executable, selected: selection),
                                "\(executable.path) selected by \(selection.path)")
            }
        }
    }

    func testSystemPathAliasesRejectOtherSelectionsAndSymlinkDirectories() throws {
        let fixture = try Fixture()
        let other = try Fixture()
        XCTAssertNotNil(try fixture.approve())
        XCTAssertNotNil(try other.approve())
        let selected = try canonical(fixture.executable)
        XCTAssertNil(try fixture.approve(path: selected, selected: canonical(other.executable)))
        let alias = fixture.root.appendingPathComponent("alias")
        try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: fixture.root)
        let linked = alias.appendingPathComponent("updates/backend-0.6.64-2/genmubot")
        XCTAssertEqual(try canonical(linked), selected)
        XCTAssertNil(try fixture.approve(path: linked, selected: linked))
        XCTAssertNil(try fixture.approve(path: selected, selected: linked))
    }

    func testSystemPathAliasesKeepRefusedAndWithdrawnUpdatesRejected() throws {
        let fixture = try Fixture()
        XCTAssertNotNil(try fixture.approve())
        let selected = try canonical(fixture.executable)
        let config = try JSONSerialization.data(withJSONObject: fixture.config())
        XCTAssertNotNil(HotBackend(config: config, version: fixture.version, executable: selected, selected: selected))
        let refused = fixture.root.appendingPathComponent("updates/backend-refused")
        try "backend-0.6.64-2\n".write(to: refused, atomically: true, encoding: .utf8)
        XCTAssertNil(HotBackend(config: config, version: fixture.version, executable: selected, selected: selected))
        try FileManager.default.removeItem(at: refused)
        try FileManager.default.removeItem(at: fixture.executable.deletingLastPathComponent().appendingPathComponent("hot.json"))
        XCTAssertNil(HotBackend(config: config, version: fixture.version, executable: selected, selected: selected))
    }

    func testBothPinnedKeysApproveOnlyMatchingManifest() throws {
        let fixture = try Fixture()
        XCTAssertNotNil(try fixture.approve())
        XCTAssertNotNil(try fixture.approve(signing: fixture.backup))
        XCTAssertNil(try fixture.approve(signing: Curve25519.Signing.PrivateKey()))
        XCTAssertNil(try fixture.approve(version: "0.6.65"))
    }

    func testManifestRejectsWrongChannelPlatformAndAsset() throws {
        let fixture = try Fixture()
        for (field, value) in [("channel", "beta"), ("kind", "package"), ("base", "0.6.63")] {
            var manifest = fixture.manifest()
            manifest[field] = value
            XCTAssertNil(try fixture.approve(manifest: manifest), field)
        }
        var manifest = fixture.manifest()
        manifest["darwin-aarch64"] = nil
        XCTAssertNil(try fixture.approve(manifest: manifest))
        for (field, value) in [("url", "https://elsewhere.example/genmubot"), ("sha256", "bad")] {
            var manifest = fixture.manifest()
            var asset = manifest["darwin-aarch64"] as! [String: Any]
            asset[field] = value
            manifest["darwin-aarch64"] = asset
            XCTAssertNil(try fixture.approve(manifest: manifest), field)
        }
    }

    func testNumbersRejectBooleansFractionsZeroAndOverflow() throws {
        let fixture = try Fixture()
        for bad in [true, 0, -1, 1.5, 4_294_967_296] as [Any] {
            var manifest = fixture.manifest()
            manifest["build"] = bad
            XCTAssertNil(try fixture.approve(manifest: manifest), "build \(bad)")
        }
        for bad in [true, 0, -1, 1.5, 314_572_801] as [Any] {
            var manifest = fixture.manifest()
            var asset = manifest["darwin-aarch64"] as! [String: Any]
            asset["size"] = bad
            manifest["darwin-aarch64"] = asset
            XCTAssertNil(try fixture.approve(manifest: manifest), "size \(bad)")
        }
        let original = String(data: try JSONSerialization.data(withJSONObject: fixture.manifest(), options: .sortedKeys), encoding: .utf8)!
        for value in ["1.0", "1e0"] {
            let raw = original.replacingOccurrences(of: "\"build\":2", with: "\"build\":\(value)")
            XCTAssertNil(try fixture.approve(rawManifest: Data(raw.utf8)), value)
        }
    }

    func testConfigAndInstallationScopeAreNotInterchangeable() throws {
        let fixture = try Fixture()
        let other = try Fixture()
        XCTAssertNil(try fixture.approve(config: other.config()))
        XCTAssertNil(try fixture.approve(selected: other.executable))
        var config = fixture.config()
        config["feedUrl"] = "http://updates.example.test/desktop/stable/latest.json"
        XCTAssertNil(try fixture.approve(config: config))
        config = fixture.config()
        config["certificateSubject"] = 42
        XCTAssertNil(try fixture.approve(config: config))
    }

    func testSymlinkCannotSubstituteAStagedExecutable() throws {
        let fixture = try Fixture()
        let approval = try fixture.approve()
        XCTAssertNotNil(approval)
        let other = fixture.root.appendingPathComponent("other")
        try fixture.bytes.write(to: other)
        try FileManager.default.removeItem(at: fixture.executable)
        try FileManager.default.createSymbolicLink(at: fixture.executable, withDestinationURL: other)
        let config = try JSONSerialization.data(withJSONObject: fixture.config())
        XCTAssertNil(HotBackend(config: config, version: fixture.version, executable: fixture.executable, selected: fixture.executable))
    }

    func testRefusedOrWithdrawnUpdateCannotBeApproved() throws {
        let fixture = try Fixture()
        XCTAssertNotNil(try fixture.approve())
        let refused = fixture.root.appendingPathComponent("updates/backend-refused")
        try "backend-0.6.64-2\n".write(to: refused, atomically: true, encoding: .utf8)
        XCTAssertNil(try fixture.approve())
        try FileManager.default.removeItem(at: refused)
        try FileManager.default.removeItem(at: fixture.executable.deletingLastPathComponent().appendingPathComponent("hot.json"))
        XCTAssertNil(HotBackend(config: try JSONSerialization.data(withJSONObject: fixture.config()),
                                version: fixture.version, executable: fixture.executable, selected: fixture.executable))
    }

    func testHashAndSizeAreCheckedAgainstTheBytesRead() throws {
        let fixture = try Fixture()
        let approval = try XCTUnwrap(fixture.approve())
        XCTAssertNil(approval.codeHash(), "arbitrary data is not a signed executable")
        try Data("changed backend bytes".utf8).write(to: fixture.executable)
        XCTAssertNil(approval.codeHash(), "a replacement cannot inherit approval")
    }

    func testSignedSnapshotMatchesOnlyTheApprovedExecutableBytes() throws {
        let fixture = try Fixture()
        let signed = fixture.root.appendingPathComponent("signed-fixture")
        try FileManager.default.copyItem(at: URL(fileURLWithPath: "/usr/bin/true"), to: signed)
        let sign = Process()
        sign.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
        sign.arguments = ["--force", "--sign", "-", "--options", "runtime", signed.path]
        sign.standardError = FileHandle.nullDevice
        try sign.run()
        sign.waitUntilExit()
        XCTAssertEqual(sign.terminationStatus, 0)
        fixture.bytes = try Data(contentsOf: signed)
        let approval = try XCTUnwrap(fixture.approve())
        var code: SecStaticCode?
        var info: CFDictionary?
        XCTAssertEqual(SecStaticCodeCreateWithPath(signed as CFURL, [], &code), errSecSuccess)
        XCTAssertEqual(SecCodeCopySigningInformation(try XCTUnwrap(code), SecCSFlags(rawValue: kSecCSSigningInformation), &info), errSecSuccess)
        let hash = try XCTUnwrap((info as? [String: Any])?[kSecCodeInfoUnique as String] as? Data)
        XCTAssertEqual(approval.codeHash(), hash.map { String(format: "%02x", $0) }.joined())
        try Data("different executable".utf8).write(to: fixture.executable)
        XCTAssertNil(approval.codeHash())
    }

    func testSealedConfigurationRejectsBytesChangedAfterValidation() throws {
        let fixture = try Fixture()
        let app = fixture.root.appendingPathComponent("Fixture.app")
        let resources = app.appendingPathComponent("Contents/Resources")
        let executables = app.appendingPathComponent("Contents/MacOS")
        try FileManager.default.createDirectory(at: resources, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: executables, withIntermediateDirectories: true)
        try FileManager.default.copyItem(at: URL(fileURLWithPath: "/usr/bin/true"), to: executables.appendingPathComponent("Fixture"))
        let plist: [String: Any] = ["CFBundleIdentifier": "test.genmubot.identity", "CFBundleExecutable": "Fixture",
                                    "CFBundlePackageType": "APPL", "CFBundleShortVersionString": fixture.version]
        try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
            .write(to: app.appendingPathComponent("Contents/Info.plist"))
        let config = try JSONSerialization.data(withJSONObject: fixture.config())
        let configFile = resources.appendingPathComponent("desktop-updates.json")
        try config.write(to: configFile)
        let sign = Process()
        sign.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
        sign.arguments = ["--force", "--sign", "-", app.path]
        sign.standardError = FileHandle.nullDevice
        try sign.run()
        sign.waitUntilExit()
        XCTAssertEqual(sign.terminationStatus, 0)
        var code: SecStaticCode?
        XCTAssertEqual(SecStaticCodeCreateWithPath(app as CFURL, [], &code), errSecSuccess)
        let signed = try XCTUnwrap(code)
        XCTAssertEqual(SecStaticCodeCheckValidity(signed, [], nil), errSecSuccess)
        let accepted = try XCTUnwrap(ServerIdentity.sealedConfiguration(signed, app: app))
        XCTAssertEqual(accepted.bytes, config)
        XCTAssertEqual(accepted.version, fixture.version)
        XCTAssertEqual(accepted.app, app)
        var signingInfo: CFDictionary?
        XCTAssertEqual(SecCodeCopySigningInformation(signed, [], &signingInfo), errSecSuccess)
        XCTAssertEqual(accepted.hash, (signingInfo as? [String: Any])?[kSecCodeInfoUnique as String] as? Data)
        try Data("substituted public keys".utf8).write(to: configFile)
        XCTAssertNil(ServerIdentity.sealedConfiguration(signed, app: app))
    }

    func testAuditTokenParsingIsExact() {
        XCTAssertEqual(ServerIdentity.token(String(repeating: "ab", count: 32)), Data(repeating: 0xab, count: 32))
        for value in ["", String(repeating: "ab", count: 31), String(repeating: "ab", count: 33),
                      String(repeating: "AB", count: 32), String(repeating: "gg", count: 32)] {
            XCTAssertNil(ServerIdentity.token(value))
        }
        XCTAssertNil(ServerIdentity(pid: 42, token: Data(repeating: 0, count: 32),
                                    install: URL(fileURLWithPath: "/synthetic/bin")))
    }

    func testDesktopBindingRequiresActualParentExactPathAndGeneration() throws {
        var words = [UInt32](repeating: 0, count: 8)
        var count = mach_msg_type_number_t(words.count)
        XCTAssertEqual(task_info(mach_task_self_, task_flavor_t(TASK_AUDIT_TOKEN), &words, &count), KERN_SUCCESS)
        let token = words.withUnsafeBytes { Data($0) }
        var code: SecCode?
        XCTAssertEqual(SecCodeCopySelf([], &code), errSecSuccess)
        let current = try XCTUnwrap(code)
        var disk: SecStaticCode?
        XCTAssertEqual(SecCodeCopyStaticCode(current, [], &disk), errSecSuccess)
        var path: CFURL?
        XCTAssertEqual(SecCodeCopyPath(try XCTUnwrap(disk), [], &path), errSecSuccess)
        let executable = try XCTUnwrap(path) as URL
        var info: CFDictionary?
        XCTAssertEqual(SecCodeCopySigningInformation(try XCTUnwrap(disk), SecCSFlags(rawValue: kSecCSSigningInformation), &info), errSecSuccess)
        let hash = try XCTUnwrap((info as? [String: Any])?[kSecCodeInfoUnique as String] as? Data)
        var requirement: SecRequirement?
        let text = "cdhash H\"\(hash.map { String(format: "%02x", $0) }.joined())\""
        XCTAssertEqual(SecRequirementCreateWithString(text as CFString, [], &requirement), errSecSuccess)
        let pinned = try XCTUnwrap(requirement)
        XCTAssertTrue(ServerIdentity.matches(token, executable: executable, requirement: pinned))
        XCTAssertFalse(ServerIdentity.matches(token, executable: URL(fileURLWithPath: "/another-install/GenmubotRune"), requirement: pinned))
        words[7] &+= 1
        XCTAssertFalse(ServerIdentity.matches(words.withUnsafeBytes { Data($0) }, executable: executable, requirement: pinned))
        XCTAssertFalse(ServerIdentity.parent(getpid(), matches: token), "a process is not its own desktop parent")
        words[5] = UInt32(getppid())
        XCTAssertTrue(ServerIdentity.parent(getpid(), matches: words.withUnsafeBytes { Data($0) }))
        XCTAssertFalse(ServerIdentity.parent(getpid(), matches: Data()), "missing parent identity fails closed")
    }

    func testBundledProcessRetainsItsExactPathAndAuditIdentity() throws {
        let fixture = try Fixture()
        var words = [UInt32](repeating: 0, count: 8)
        var count = mach_msg_type_number_t(words.count)
        XCTAssertEqual(task_info(mach_task_self_, task_flavor_t(TASK_AUDIT_TOKEN), &words, &count), KERN_SUCCESS)
        let token = words.withUnsafeBytes { Data($0) }
        var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
        XCTAssertGreaterThan(proc_pidpath(getpid(), &path, UInt32(path.count)), 0)
        let current = path.withUnsafeBufferPointer { URL(fileURLWithPath: String(cString: $0.baseAddress!)) }
        let install = fixture.root.appendingPathComponent("bundle")
        try FileManager.default.createDirectory(at: install, withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(at: install.appendingPathComponent("genmubot"), withDestinationURL: current)
        let identity = try XCTUnwrap(ServerIdentity(pid: getpid(), token: token, install: install))
        XCTAssertTrue(identity.isCurrent())
        var pair = [Int32](repeating: -1, count: 2)
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &pair), 0)
        defer { close(pair[0]); close(pair[1]) }
        XCTAssertTrue(identity.accepts(pair[0]))
        words[7] &+= 1
        let wrongGeneration = words.withUnsafeBytes { Data($0) }
        XCTAssertNil(ServerIdentity(pid: getpid(), token: wrongGeneration, install: install))
    }
}
