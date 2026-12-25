import CryptoKit
import Foundation
import Security
import UIKit

/// What the Rust app asks of the phone as plain calls (`Native` in src/native.rs). The ciphers are CryptoKit's.
final class PhoneNative: Native {
    func random(n: UInt32) -> Data {
        var bytes = [UInt8](repeating: 0, count: Int(n))
        let status = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
        precondition(status == errSecSuccess, "no random bytes")
        return Data(bytes)
    }

    func hkdf(ikm: Data, salt: Data, info: String) -> Data {
        let key = HKDF<SHA256>.deriveKey(inputKeyMaterial: SymmetricKey(data: ikm), salt: salt, info: Data(info.utf8), outputByteCount: 32)
        return key.withUnsafeBytes { Data($0) }
    }

    func seal(key: Data, nonce: Data, plain: Data) -> Data {
        guard key.count == 32, let n = try? ChaChaPoly.Nonce(data: nonce),
              let box = try? ChaChaPoly.seal(plain, using: SymmetricKey(data: key), nonce: n) else { return Data() }
        return box.ciphertext + box.tag
    }

    func unseal(key: Data, nonce: Data, sealed: Data) -> Data? {
        guard key.count == 32, sealed.count >= 16, let n = try? ChaChaPoly.Nonce(data: nonce),
              let box = try? ChaChaPoly.SealedBox(nonce: n, ciphertext: sealed.dropLast(16), tag: sealed.suffix(16)) else { return nil }
        return try? ChaChaPoly.open(box, using: SymmetricKey(data: key))
    }

    func x25519Public(secret: Data) -> Data {
        (try? Curve25519.KeyAgreement.PrivateKey(rawRepresentation: secret))?.publicKey.rawRepresentation ?? Data()
    }

    func x25519(secret: Data, peer: Data) -> Data? {
        guard let mine = try? Curve25519.KeyAgreement.PrivateKey(rawRepresentation: secret),
              let theirs = try? Curve25519.KeyAgreement.PublicKey(rawRepresentation: peer),
              let shared = try? mine.sharedSecretFromKeyAgreement(with: theirs) else { return nil }
        return shared.withUnsafeBytes { Data($0) }
    }

    func post(url: String, body: String) -> UInt16 {
        guard let url = URL(string: url), url.scheme == "https" else { return 0 }
        var request = URLRequest(url: url, timeoutInterval: 15)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = Data(body.utf8)
        let done = DispatchSemaphore(value: 0)
        var status = 0
        URLSession.shared.dataTask(with: request) { _, response, _ in
            status = (response as? HTTPURLResponse)?.statusCode ?? 0
            done.signal()
        }.resume()
        done.wait()
        return UInt16(clamping: status)
    }

    func fetch(url: String, body: String) -> Fetched {
        // https, or a relay on this Mac (a test)
        guard let url = URL(string: url), url.scheme == "https" || (url.scheme == "http" && url.host == "127.0.0.1") else { return Fetched(status: 0, body: "") }
        var request = URLRequest(url: url, timeoutInterval: 15)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = Data(body.utf8)
        let done = DispatchSemaphore(value: 0)
        var answer = Fetched(status: 0, body: "")
        URLSession.shared.dataTask(with: request) { data, response, _ in
            answer = Fetched(status: UInt16(clamping: (response as? HTTPURLResponse)?.statusCode ?? 0), body: String(decoding: data ?? Data(), as: UTF8.self))
            done.signal()
        }.resume()
        done.wait()
        return answer
    }

    func wsOpen(url: String, headers: [String: String]) -> WsOpened {
        guard let url = URL(string: url), url.scheme == "wss" || (url.scheme == "ws" && url.host == "127.0.0.1") else { return WsOpened(id: 0, status: 0) }
        return Sockets.shared.open(url, headers)
    }

    func wsSend(id: UInt64, text: String) -> Bool {
        Sockets.shared[id]?.send(text) ?? false
    }

    func wsRead(id: UInt64, ms: UInt32) -> WsRead {
        Sockets.shared[id]?.read(ms) ?? .closed
    }

    func wsClose(id: UInt64) {
        Sockets.shared.close(id)
    }

    func systemDark() -> Bool {
        UIScreen.main.traitCollection.userInterfaceStyle != .light
    }

    func utcOffset() -> Int32 {
        Int32(TimeZone.current.secondsFromGMT())
    }
}
