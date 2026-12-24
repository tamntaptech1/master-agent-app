import RustCanvasPush
import SwiftUI

@main
struct MasterAgentApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var push

    init() {
        // before the first view makes the Rust app, which asks it things at once
        setNative(native: PhoneNative())
    }

    var body: some Scene {
        WindowGroup { ContentView() }
    }
}

final class AppDelegate: PushAppDelegate {
    /// The silent push of a Mac whose questions are over, also while the app is closed: their notifications go.
    @objc func application(_ application: UIApplication, didReceiveRemoteNotification userInfo: [AnyHashable: Any],
                           fetchCompletionHandler done: @escaping (UIBackgroundFetchResult) -> Void) {
        guard let sealed = userInfo["ma_clear"] as? String, let note = NoteCenter.open(sealed), let rule = NoteRule(clear: note) else { return done(.noData) }
        NoteCenter.remove([rule]) { DispatchQueue.main.async { done(.newData) } }
    }
}
