// SPDX-License-Identifier: AGPL-3.0-only
import CryptoKit
import Darwin
import Foundation
import Security

struct ServerIdentity {
    let token: Data
    let executable: URL
    let requirement: SecRequirement?
    let desktop: (token: Data, executable: URL, requirement: SecRequirement)?

    init?(pid: pid_t, token: Data, install: URL, desktopToken: Data? = nil, selected: URL? = nil) {
        guard token.count == 32, token.withUnsafeBytes({ $0.loadUnaligned(fromByteOffset: 20, as: pid_t.self) }) == pid,
              let code = Self.code(token), let path = Self.path(code) else { return nil }
        self.token = token
        executable = path
        let bundled = install.appendingPathComponent("genmubot").resolvingSymlinksInPath()
        if path == bundled {
            requirement = nil
            desktop = nil
        } else {
            let app = install.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            guard install == app.appendingPathComponent("Contents/MacOS/bin"), app.pathExtension == "app",
                  let config = Self.configuration(app),
                  let desktopToken, let selected,
                  let desktopRequirement = Self.requirement("cdhash H\"\(config.hash.map { String(format: "%02x", $0) }.joined())\""),
                  Self.parent(pid, matches: desktopToken),
                  Self.matches(desktopToken, executable: config.app, requirement: desktopRequirement),
                  let approval = HotBackend(config: config.bytes, version: config.version, executable: path, selected: selected),
                  let hash = approval.codeHash(),
                  let pinned = Self.requirement("cdhash H\"\(hash)\"") else { return nil }
            requirement = pinned
            desktop = (desktopToken, config.app, desktopRequirement)
        }
        guard isCurrent() else { return nil }
    }

    func accepts(_ fd: Int32) -> Bool {
        var peer = [UInt8](repeating: 0, count: 32)
        var count = socklen_t(peer.count)
        guard getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, &peer, &count) == 0,
              count == token.count, Data(peer) == token else { return false }
        return isCurrent()
    }

    func isCurrent() -> Bool {
        if let desktop {
            guard Self.parent(token.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: 20, as: pid_t.self) }, matches: desktop.token),
                  Self.matches(desktop.token, executable: desktop.executable, requirement: desktop.requirement) else { return false }
        }
        guard let code = Self.code(token), Self.path(code) == executable else { return false }
        return requirement.map { SecCodeCheckValidity(code, [], $0) == errSecSuccess } ?? true
    }

    static func parent(_ pid: pid_t, matches token: Data) -> Bool {
        guard token.count == 32 else { return false }
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout.size(ofValue: info))
        return proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size
            && info.pbi_ppid == token.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: 20, as: UInt32.self) }
    }

    static func matches(_ token: Data, executable: URL, requirement: SecRequirement) -> Bool {
        guard let code = code(token), path(code) == executable else { return false }
        return SecCodeCheckValidity(code, [], requirement) == errSecSuccess
    }

    static func token(_ text: String) -> Data? {
        guard text.count == 64, text.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else { return nil }
        var bytes = [UInt8]()
        var index = text.startIndex
        while index < text.endIndex {
            let end = text.index(index, offsetBy: 2)
            guard let byte = UInt8(text[index..<end], radix: 16) else { return nil }
            bytes.append(byte)
            index = end
        }
        return Data(bytes)
    }

    private static func code(_ token: Data) -> SecCode? {
        var code: SecCode?
        guard SecCodeCopyGuestWithAttributes(nil, [kSecGuestAttributeAudit as String: token] as CFDictionary, [], &code)
                == errSecSuccess else { return nil }
        return code
    }

    private static func path(_ code: SecCode) -> URL? {
        var disk: SecStaticCode?
        var path: CFURL?
        guard SecCodeCopyStaticCode(code, [], &disk) == errSecSuccess, let disk,
              SecCodeCopyPath(disk, [], &path) == errSecSuccess else { return nil }
        return path.map { $0 as URL }
    }

    private static func requirement(_ text: String) -> SecRequirement? {
        var result: SecRequirement?
        guard SecRequirementCreateWithString(text as CFString, [], &result) == errSecSuccess else { return nil }
        return result
    }

    private static func configuration(_ app: URL) -> (bytes: Data, version: String, app: URL, hash: Data)? {
        var own: SecCode?
        var ownDisk: SecStaticCode?
        var info: CFDictionary?
        var installation: SecStaticCode?
        guard SecCodeCopySelf([], &own) == errSecSuccess, let own,
              SecCodeCheckValidity(own, [], nil) == errSecSuccess,
              SecCodeCopyStaticCode(own, [], &ownDisk) == errSecSuccess, let ownDisk,
              SecCodeCopySigningInformation(ownDisk, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
              let team = (info as? [String: Any])?[kSecCodeInfoTeamIdentifier as String] as? String,
              let signedByUs = requirement("anchor apple generic and certificate leaf[subject.OU] = \"\(team)\""),
              SecStaticCodeCreateWithPath(app as CFURL, [], &installation) == errSecSuccess, let installation,
              SecStaticCodeCheckValidity(installation, [], signedByUs) == errSecSuccess else { return nil }
        return sealedConfiguration(installation, app: app)
    }

    static func sealedConfiguration(_ installation: SecStaticCode, app: URL) -> (bytes: Data, version: String, app: URL, hash: Data)? {
        var info: CFDictionary?
        guard let bytes = read(app.appendingPathComponent("Contents/Resources/desktop-updates.json"), limit: 65536),
              SecCodeValidateFileResource(installation, "Resources/desktop-updates.json" as CFString, bytes as CFData, []) == errSecSuccess,
              SecCodeCopySigningInformation(installation, [], &info) == errSecSuccess,
              let plist = (info as? [String: Any])?[kSecCodeInfoPList as String] as? [String: Any],
              let version = plist["CFBundleShortVersionString"] as? String,
              let hash = (info as? [String: Any])?[kSecCodeInfoUnique as String] as? Data, hash.count == 20 else { return nil }
        // Security identifies a running app by its bundle root, unlike a standalone backend.
        return (bytes, version, app, hash)
    }

    static func read(_ url: URL, limit: Int) -> Data? {
        guard let file = try? FileHandle(forReadingFrom: url) else { return nil }
        defer { try? file.close() }
        guard let data = try? file.read(upToCount: limit + 1), data.count <= limit else { return nil }
        return data
    }
}

struct HotBackend {
    let executable: URL
    let size: Int
    let hash: String

    init?(config: Data, version: String, executable: URL, selected: URL) {
        // `selected` comes from this backend's authenticated desktop parent, not its account HOME.
        // Rust realpath and Foundation can spell the same system path as /private/var and /var.
        let executable = executable.standardizedFileURL
        let selected = selected.standardizedFileURL
        guard executable == selected, selected.resolvingSymlinksInPath() == selected else { return nil }
        guard let settings = try? JSONSerialization.jsonObject(with: config) as? [String: Any], settings.count == 4,
              let feedText = settings["feedUrl"] as? String, let feed = URL(string: feedText),
              feed.scheme == "https", feed.host != nil, feed.user == nil, feed.password == nil,
              feed.query == nil, feed.fragment == nil, feed.path.hasSuffix("/stable/latest.json"),
              settings["certificateSubject"] is NSNull || settings["certificateSubject"] is String,
              let primary = settings["manifestPublicKey"] as? String, let backup = settings["backupPublicKey"] as? String,
              let first = Self.key(primary), let second = Self.key(backup),
              let bytes = ServerIdentity.read(executable.deletingLastPathComponent().appendingPathComponent("hot.json"), limit: 65536),
              let encoded = ServerIdentity.read(executable.deletingLastPathComponent().appendingPathComponent("hot.json.sig"), limit: 65536),
              let signatureText = String(data: encoded, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
              let signature = Data(base64Encoded: signatureText), signature.count == 64, signature.base64EncodedString() == signatureText,
              first.isValidSignature(signature, for: bytes) || second.isValidSignature(signature, for: bytes),
              let manifest = try? JSONSerialization.jsonObject(with: bytes) as? [String: Any],
              manifest["channel"] as? String == "stable", manifest["kind"] as? String == "backend", manifest["base"] as? String == version,
              let build = Self.integer(manifest["build"], maximum: Int(UInt32.max)),
              let asset = manifest["darwin-aarch64"] as? [String: Any],
              let assetSize = Self.integer(asset["size"], maximum: 300 * 1024 * 1024),
              let assetHash = asset["sha256"] as? String, Self.hex(assetHash),
              let url = URL(string: "v\(version)/backend-\(build)/genmubot", relativeTo: feed)?.absoluteURL,
              asset["url"] as? String == url.absoluteString else { return nil }
        let root = selected.deletingLastPathComponent().deletingLastPathComponent()
        let expected = root.appendingPathComponent("backend-\(version)-\(build)/genmubot")
        let refused = ServerIdentity.read(root.appendingPathComponent("backend-refused"), limit: 65536)
            .flatMap { String(data: $0, encoding: .utf8) }?.trimmingCharacters(in: .whitespacesAndNewlines)
        guard root.lastPathComponent == "updates", executable == expected,
              refused != expected.deletingLastPathComponent().lastPathComponent else { return nil }
        self.executable = executable
        size = assetSize
        hash = assetHash
    }

    func codeHash() -> String? {
        guard let data = ServerIdentity.read(executable, limit: size), data.count == size,
              SHA256.hash(data: data).map({ String(format: "%02x", $0) }).joined() == hash else { return nil }
        // The signature and the manifest hash must describe the same bytes, even during replacement.
        var template = Array((NSTemporaryDirectory() + "genmubot-helper-identity.XXXXXX").utf8CString)
        let fd = mkstemp(&template)
        guard fd >= 0 else { return nil }
        let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        let path = template.withUnsafeBufferPointer { String(cString: $0.baseAddress!) }
        defer { try? file.close(); unlink(path) }
        guard (try? file.write(contentsOf: data)) != nil else { return nil }
        var code: SecStaticCode?
        var info: CFDictionary?
        guard SecStaticCodeCreateWithPath(URL(fileURLWithPath: path) as CFURL, [], &code) == errSecSuccess, let code,
              SecStaticCodeCheckValidity(code, [], nil) == errSecSuccess,
              SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
              let values = info as? [String: Any], let flags = values[kSecCodeInfoFlags as String] as? UInt32,
              flags & 0x10000 != 0, let hash = values[kSecCodeInfoUnique as String] as? Data, hash.count == 20 else { return nil }
        return hash.map { String(format: "%02x", $0) }.joined()
    }

    static func integer(_ value: Any?, maximum: Int) -> Int? {
        guard let number = value as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID(),
              !CFNumberIsFloatType(unsafeBitCast(number, to: CFNumber.self)),
              let integer = Int(number.stringValue), integer > 0, integer <= maximum else { return nil }
        return integer
    }

    private static func hex(_ value: String) -> Bool {
        value.count == 64 && value.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }

    private static func key(_ pem: String) -> Curve25519.Signing.PublicKey? {
        var lines = pem.trimmingCharacters(in: .newlines).components(separatedBy: .newlines)
        guard lines.first == "-----BEGIN PUBLIC KEY-----", lines.last == "-----END PUBLIC KEY-----" else { return nil }
        lines.removeFirst(); lines.removeLast()
        let prefix = Data([0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00])
        guard let der = Data(base64Encoded: lines.joined()), der.count == 44, der.starts(with: prefix) else { return nil }
        return try? Curve25519.Signing.PublicKey(rawRepresentation: der.dropFirst(12))
    }
}
