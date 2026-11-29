import CryptoKit
import Foundation
import Security

struct ScanLink: Equatable {
    let url: URL
    let fingerprint: String

    init?(_ string: String) {
        guard let link = URLComponents(string: string.trimmingCharacters(in: .whitespacesAndNewlines)),
              link.scheme == "thodscan", link.host == "connect" else { return nil }
        func value(_ name: String) -> String? {
            let matches = link.queryItems?.filter { $0.name == name }
            return matches?.count == 1 ? matches?.first?.value : nil
        }
        guard let host = value("host"), let port = value("port").flatMap(UInt16.init), port > 0,
              let token = value("token"), token.utf8.count == 40, Self.hex(token),
              let pin = value("fp"), pin.utf8.count == 64, Self.hex(pin) else { return nil }
        let octets = host.split(separator: ".", omittingEmptySubsequences: false)
        guard octets.count == 4, octets.allSatisfy({ UInt8($0) != nil }) else { return nil }
        var socket = URLComponents()
        socket.scheme = "wss"
        socket.host = host
        socket.port = Int(port)
        socket.path = "/s/\(token)/ws"
        guard let url = socket.url else { return nil }
        self.url = url
        fingerprint = pin.lowercased()
    }

    private static func hex(_ value: String) -> Bool {
        value.utf8.allSatisfy { (48...57).contains($0) || (65...70).contains($0) || (97...102).contains($0) }
    }
}

final class PinnedServer: NSObject, URLSessionDelegate {
    let link: ScanLink
    init(_ link: ScanLink) { self.link = link }

    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge,
                    completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        let space = challenge.protectionSpace
        if space.authenticationMethod == NSURLAuthenticationMethodServerTrust,
           space.host == link.url.host, space.port == link.url.port,
           let trust = space.serverTrust,
           let leaf = (SecTrustCopyCertificateChain(trust) as? [SecCertificate])?.first {
            let actual = SHA256.hash(data: SecCertificateCopyData(leaf) as Data)
                .map { String(format: "%02x", $0) }.joined()
            if actual == link.fingerprint {
                completionHandler(.useCredential, URLCredential(trust: trust))
                return
            }
        }
        completionHandler(.cancelAuthenticationChallenge, nil)
    }
}

extension Data {
    mutating func little<T: FixedWidthInteger>(_ value: T) {
        var bytes = value.littleEndian
        Swift.withUnsafeBytes(of: &bytes) { append(contentsOf: $0) }
    }

    mutating func float(_ value: Float) { little(value.bitPattern) }
}

enum ScanWire {
    struct Ack: Decodable {
        let last_seq: UInt64
        let next_seq: UInt64
        let message: String?
    }

    private static let crcTable: [UInt32] = (0..<256).map { index in
        (0..<8).reduce(UInt32(index)) { value, _ in
            (value >> 1) ^ ((value & 1) == 1 ? 0xedb88320 : 0)
        }
    }

    private static func crc(_ header: some Sequence<UInt8>, _ payload: some Sequence<UInt8>) -> UInt32 {
        func update(_ hash: UInt32, _ byte: UInt8) -> UInt32 {
            (hash >> 8) ^ crcTable[Int((hash ^ UInt32(byte)) & 255)]
        }
        return ~payload.reduce(header.reduce(UInt32.max, update), update)
    }

    static func packet(_ kind: UInt8, _ sequence: UInt64, _ payload: Data) -> Data {
        var data = Data([84, 72, 83, 49, kind, 0, 0, 0])
        data.little(sequence)
        data.little(UInt32(payload.count))
        data.little(crc(data, payload))
        data.append(payload)
        return data
    }

    static func unpack(_ data: Data) -> (UInt8, Data)? {
        guard (24...8 * 1024 * 1024).contains(data.count),
              data.prefix(4).elementsEqual([84, 72, 83, 49]),
              data[5..<8].allSatisfy({ $0 == 0 }) else { return nil }
        func word(_ offset: Int) -> UInt32 {
            (0..<4).reduce(0) { $0 | UInt32(data[offset + $1]) << (8 * $1) }
        }
        let payload = data.dropFirst(24)
        guard word(16) == payload.count, word(20) == crc(data.prefix(20), payload) else { return nil }
        return (data[4], Data(payload))
    }

    // A standard Zstandard frame containing raw blocks, with an explicit content size.
    static func zstdFrame(_ contents: Data) -> Data {
        var frame = Data([0x28, 0xb5, 0x2f, 0xfd, 0xa0])
        frame.little(UInt32(contents.count))
        var offset = 0
        repeat {
            let end = min(offset + 131_072, contents.count)
            let header = UInt32((end - offset) << 3) | (end == contents.count ? 1 : 0)
            frame.append(contentsOf: [UInt8(truncatingIfNeeded: header),
                                      UInt8(truncatingIfNeeded: header >> 8), UInt8(header >> 16)])
            frame.append(contents[offset..<end])
            offset = end
        } while offset < contents.count
        return frame
    }
}
