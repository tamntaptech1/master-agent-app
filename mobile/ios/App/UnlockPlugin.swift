import LocalAuthentication
import RustCanvasPluginKit
import Security
import UIKit

/// Swift half of the app's `unlock` plugin (src/unlock.rs): a Mac's login password in the Keychain of this device only, readable only with
/// Face ID as enrolled when it was saved (no passcode in its place). Every read asks again.
final class UnlockPlugin: NSObject, RustCanvasPlugin {
    let ns = "unlock"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?

    func start(_ ctx: RustCanvasContext) { self.ctx = ctx }

    func call(_ call: RustCanvasCall) {
        guard let mac = call.args["mac"] as? String, !mac.isEmpty else { ctx?.fail(call.token, "no Mac"); return }
        let item: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "master-agent.mac-password",
            kSecAttrAccount as String: mac,
        ]
        let name = call.args["name"] as? String ?? "your Mac"
        switch call.op {
        case "read": read(call.token, item, name)
        case "save": ask(call.token, item, name)
        case "forget":
            SecItemDelete(item as CFDictionary)
            ctx?.reply(call.token, [:])
        default: ctx?.fail(call.token, "unknown op '\(call.op)'")
        }
    }

    private func read(_ token: UInt64, _ item: [String: Any], _ name: String) {
        // is there one at all, without a prompt
        let silent = LAContext()
        silent.interactionNotAllowed = true
        var probe = item
        probe[kSecUseAuthenticationContext as String] = silent
        if SecItemCopyMatching(probe as CFDictionary, nil) == errSecItemNotFound {
            ctx?.reply(token, ["password": NSNull()])
            return
        }
        let context = LAContext()
        context.localizedFallbackTitle = ""
        context.evaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, localizedReason: "Unlock \(name)") { [ctx] ok, error in
            guard ok else {
                let cancelled = [.userCancel, .appCancel, .systemCancel].contains((error as? LAError)?.code)
                ctx?.fail(token, cancelled ? "cancelled" : "Face ID did not pass")
                return
            }
            var query = item
            query[kSecReturnData as String] = true
            query[kSecUseAuthenticationContext as String] = context
            var found: CFTypeRef?
            let status = SecItemCopyMatching(query as CFDictionary, &found)
            context.invalidate()
            if status == errSecSuccess, let data = found as? Data {
                ctx?.reply(token, ["password": String(decoding: data, as: UTF8.self)])
            } else if status == errSecItemNotFound {
                ctx?.reply(token, ["password": NSNull()])
            } else {
                ctx?.fail(token, "keychain \(status)")
            }
        }
    }

    private func ask(_ token: UInt64, _ item: [String: Any], _ name: String) {
        let alert = UIAlertController(title: "Password of \(name)", message: "The one that unlocks its screen. It is kept only in this iPhone's Keychain, and Face ID is asked every time it is used.", preferredStyle: .alert)
        alert.addTextField { field in
            field.isSecureTextEntry = true
            field.placeholder = "Mac password"
            field.autocorrectionType = .no
            field.autocapitalizationType = .none
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { [ctx] _ in ctx?.fail(token, "cancelled") })
        alert.addAction(UIAlertAction(title: "Save", style: .default) { [weak self, weak alert] _ in
            self?.keep(token, item, alert?.textFields?.first?.text ?? "")
        })
        var top = UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first?.rootViewController
        while let next = top?.presentedViewController { top = next }
        top?.present(alert, animated: true)
    }

    private func keep(_ token: UInt64, _ item: [String: Any], _ password: String) {
        guard !password.isEmpty else { ctx?.fail(token, "cancelled"); return }
        SecItemDelete(item as CFDictionary)
        guard let access = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly, .biometryCurrentSet, nil) else {
            ctx?.fail(token, "no access control")
            return
        }
        var new = item
        new[kSecValueData as String] = Data(password.utf8)
        new[kSecAttrAccessControl as String] = access
        let status = SecItemAdd(new as CFDictionary, nil)
        if status == errSecSuccess {
            ctx?.reply(token, ["saved": true])
        } else {
            ctx?.fail(token, "Set a passcode and Face ID on this iPhone first (keychain \(status))")
        }
    }
}
