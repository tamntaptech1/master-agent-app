import RustCanvasPush
import SwiftUI

@main
struct MasterAgentApp: App {
    @UIApplicationDelegateAdaptor(PushAppDelegate.self) private var push

    init() {
        // before the first view makes the Rust app, which asks it things at once
        setNative(native: PhoneNative())
    }

    var body: some Scene {
        WindowGroup { ContentView() }
    }
}
