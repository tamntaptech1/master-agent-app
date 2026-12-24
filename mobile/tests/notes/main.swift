// The rules that say which delivered notifications are over (ios/Shared/NoteRules.swift), run on the Mac by tests/notes.rs.
import Foundation

var failed = 0
func check(_ ok: Bool, _ what: String, line: Int = #line) {
    if !ok { failed += 1; print("line \(line): \(what)") }
}
func json(_ text: String) -> [String: Any] {
    (try! JSONSerialization.jsonObject(with: Data(text.utf8))) as! [String: Any]
}
/// A notification as the extension kept it.
func told(_ pane: Int, _ ask: String?, at: Int = 10, master: String = "w1", mac: String = "m1") -> Told {
    var d: [String: Any] = ["mac": mac, "master": master, "pane": pane, "at": at]
    d["ask"] = ask
    return Told(d)!
}
func removed(_ rules: [NoteRule], _ t: Told) -> Bool { rules.contains { $0.removes(t) } }

// a new note: the older one of its pane goes, a question that no longer waits in its window goes, the rest stays
let new = json(#"{"v":1,"at":20,"mac":{"id":"m1","name":"Mac"},"master":{"id":"w1","name":"shop"},"pane":2,"ask":"b","open":["2:b","3:c"]}"#)
let rules = NoteRule.by(newNote: new)
check(removed(rules, told(2, "a")), "the pane's older question is replaced")
check(removed(rules, told(2, "b")), "the same question told again is one notification")
check(removed(rules, told(5, "d")), "answered in the meantime")
check(!removed(rules, told(3, "c")), "still waits")
check(!removed(rules, told(5, "d", master: "w2")), "another window's is not this note's to judge")
check(!removed(rules, told(2, "a", mac: "m2")), "another Mac")
check(!removed(rules, told(5, "d", at: 30)), "told after this note was written")

// a note of an older hub names no open questions: only the pane's older one goes
let older = NoteRule.by(newNote: json(#"{"at":20,"mac":{"id":"m1"},"master":{"id":"w1"},"pane":2,"ask":"b"}"#))
check(removed(older, told(2, "a")) && !removed(older, told(5, "d")), "old hub")

// the silent push of one window, and of a whole Mac (unpaired)
let window = NoteRule(clear: json(#"{"at":20,"mac":{"id":"m1"},"master":{"id":"w1"},"open":["3:c"]}"#))!
check(removed([window], told(2, "a")) && !removed([window], told(3, "c")), "one window")
check(!removed([window], told(2, "a", master: "w2")) && !removed([window], told(2, "a", at: 30)), "not another window's, not a newer one")
let all = NoteRule(clear: json(#"{"at":20,"mac":{"id":"m1"},"open":[]}"#))!
check(removed([all], told(2, "a", master: "w2")) && !removed([all], told(2, "a", mac: "m2")), "the whole Mac")
check(NoteRule(clear: new) == nil, "a question is not a clear")

// the app's own rule, and a notification an older app worded (no question id)
let app = NoteRule(json(#"{"mac":"m1","keep":["w1:3:c"]}"#))!
check(removed([app], told(2, "a")) && removed([app], told(3, "old")) && !removed([app], told(3, "c")), "the app")
check(removed([app], told(2, nil)) && !removed([app], told(3, nil)), "without an id the pane decides")

if failed > 0 { exit(1) }
print("ok")
