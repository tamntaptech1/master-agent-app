import Foundation
import RustCanvasPushSealed
import Security
import UserNotifications

/// Words a push on the phone. The Mac seals who needs you with a key only this phone and that Mac hold; the relay and
/// Apple see "A master needs you" and nothing else. Also keeps the relay's ticket for the app.
final class NotificationService: UNNotificationServiceExtension {
    override func didReceive(_ request: UNNotificationRequest, withContentHandler done: @escaping (UNNotificationContent) -> Void) {
        guard let content = request.content.mutableCopy() as? UNMutableNotificationContent else { return done(request.content) }
        if let ticket = content.userInfo["ma_ticket"] as? String {
            Keychain.set("push.ticket", ticket)
            content.sound = nil
            content.interruptionLevel = .passive
            return done(content)
        }
        guard let sealed = content.userInfo["ma"] as? String, let note = open(sealed) else { return done(content) }
        let mac = note["mac"] as? [String: Any] ?? [:]
        let master = note["master"] as? [String: Any] ?? [:]
        let macName = mac["name"] as? String ?? "your Mac"
        let isMaster = note["role"] as? String == "master"
        content.title = "\(master["name"] as? String ?? "A master") needs you"
        if let worker = note["worker"] as? String, !worker.isEmpty, !isMaster {
            content.body = "\(worker) is waiting for an answer · \(macName)"
        } else {
            content.body = "The master has a question for you · \(macName)"
        }
        // what the app opens on a tap
        var data: [String: Any] = [:]
        data["mac"] = mac["id"]
        data["master"] = master["id"]
        data["pane"] = note["pane"]
        if let json = try? JSONSerialization.data(withJSONObject: ["title": content.title, "body": content.body, "data": data]) {
            content.userInfo["opened"] = String(decoding: json, as: UTF8.self)
        }
        // a kind turned off in the app still arrives, quietly
        let prefs = Keychain.json("push.prefs") as? [String: Any] ?? [:]
        if prefs[isMaster ? "master" : "workers"] as? Bool == false {
            content.sound = nil
            content.interruptionLevel = .passive
        }
        done(content)
    }

    /// Each paired Mac has its own key: the one that opens the note is the sender.
    private func open(_ sealed: String) -> [String: Any]? {
        let keys = Keychain.json("push.keys") as? [[String: Any]] ?? []
        for entry in keys {
            if let text = entry["key"] as? String, let key = Data(base64Encoded: text), let note = SealedNote.open(sealed, key: key) {
                return note
            }
        }
        return nil
    }
}

/// The items the app shares with this extension (the `secure` plugin's shared scope).
private enum Keychain {
    static func query(_ key: String) -> [String: Any]? {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "RustCanvasKeychainGroup") as? String, !group.isEmpty else { return nil }
        return [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "rustcanvas.secure.shared",
            kSecAttrAccount as String: key,
            kSecAttrAccessGroup as String: group,
        ]
    }

    static func json(_ key: String) -> Any? {
        guard var q = query(key) else { return nil }
        q[kSecReturnData as String] = true
        var found: CFTypeRef?
        guard SecItemCopyMatching(q as CFDictionary, &found) == errSecSuccess, let data = found as? Data else { return nil }
        return try? JSONSerialization.jsonObject(with: data)
    }

    static func set(_ key: String, _ value: String) {
        guard let q = query(key) else { return }
        let data = Data(value.utf8)
        if SecItemUpdate(q as CFDictionary, [kSecValueData as String: data] as CFDictionary) == errSecItemNotFound {
            var item = q
            item[kSecValueData as String] = data
            item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            SecItemAdd(item as CFDictionary, nil)
        }
    }
}
