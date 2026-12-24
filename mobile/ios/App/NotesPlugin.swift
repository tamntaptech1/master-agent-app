import RustCanvasPluginKit

/// Swift half of the app's `notes` plugin (src/notes.rs): removes the delivered notifications the app's rules say are over.
final class NotesPlugin: RustCanvasPlugin {
    let ns = "notes"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?

    func start(_ ctx: RustCanvasContext) { self.ctx = ctx }

    func call(_ call: RustCanvasCall) {
        guard call.op == "tidy" else { ctx?.fail(call.token, "unknown op '\(call.op)'"); return }
        NoteCenter.remove((call.args["rules"] as? [[String: Any]] ?? []).compactMap { NoteRule($0) }) {}
    }
}
