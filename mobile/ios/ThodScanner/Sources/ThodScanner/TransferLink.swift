import CryptoKit
import Foundation
import Security

struct TransferLink: Equatable {
    let url: URL
    let fingerprint: String

    init?(_ string: String) {
        guard let link = URLComponents(string: string.trimmingCharacters(in: .whitespacesAndNewlines)),
              link.scheme == "thodscan", link.host == "send" else { return nil }
        func value(_ name: String) -> String? {
            let matches = link.queryItems?.filter { $0.name == name }
            return matches?.count == 1 ? matches?.first?.value : nil
        }
        guard let host = value("host"), let port = value("port").flatMap(UInt16.init), port > 0,
              let token = value("token"), token.utf8.count == 40, Self.hex(token),
              let pin = value("fp"), pin.utf8.count == 64, Self.hex(pin) else { return nil }
        let octets = host.split(separator: ".", omittingEmptySubsequences: false)
        guard octets.count == 4, octets.allSatisfy({ UInt8($0) != nil }) else { return nil }
        var endpoint = URLComponents()
        endpoint.scheme = "https"
        endpoint.host = host
        endpoint.port = Int(port)
        endpoint.path = "/s/\(token)/model"
        guard let url = endpoint.url else { return nil }
        self.url = url
        fingerprint = pin.lowercased()
    }

    private static func hex(_ value: String) -> Bool {
        value.utf8.allSatisfy { (48...57).contains($0) || (65...70).contains($0) || (97...102).contains($0) }
    }
}

final class PinnedServer: NSObject, URLSessionDelegate {
    let link: TransferLink
    init(_ link: TransferLink) { self.link = link }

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
