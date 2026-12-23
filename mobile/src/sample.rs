//! The sample data: three made-up Macs inside the app that answer like a hub, so every screen and action can be seen without one. The
//! same data as `master-agent hub demo` and the app's mockups. Nothing leaves the phone.
use serde_json::{json, Value};

const MIN: u64 = 60_000;

/// The Macs: (key, name, mode, offline).
pub const MACS: [(&str, &str, &str, bool); 3] = [("sample-mbp", "MacBook Pro", "control", false), ("sample-mini", "Mac mini", "control", false), ("sample-studio", "Mac Studio", "view", true)];

struct Window {
    mac: &'static str,
    id: &'static str,
    name: &'static str,
    panes: Vec<Value>,
    items: Value,
    done: Value,
    feeds: Vec<(u64, Vec<Value>)>,
}

pub struct Sample {
    windows: Vec<Window>,
    /// the first answer to schema-migrate is refused, as when the question changed under the finger
    refused: bool,
}

/// What a request did: the reply, whether the window changed, and a pane that moves on later.
pub struct Done {
    pub reply: Value,
    pub changed: Option<Value>,
    pub later: Option<(u64, String, u64)>,
}

fn pane(n: u64, name: &str, ui: &str, since_ms: u64, line: &str) -> Value {
    json!({"pane": n, "name": name, "role": if n == 1 { "master" } else { "worker" }, "proc": "alive", "ui": ui, "since_ms": since_ms,
           "line": line, "title": name, "chat": true, "ask": null})
}

fn permission(id: &str, body: &[&str], second: &str) -> Value {
    json!({"id": id, "kind": "permission", "title": "Do you want to proceed?", "body": body, "options": [
        {"n": 1, "text": "Yes", "cursor": true},
        {"n": 2, "text": second, "cursor": false},
        {"n": 3, "text": "No, and tell Claude what to do differently", "cursor": false}]})
}

fn ask_of(window: &str, pane: u64) -> Option<Value> {
    Some(match (window, pane) {
        ("shop", 2) => permission("sample-publish", &["Bash command", "Deploy the web build to hosting", "npm run build && firebase deploy --only hosting"], "Yes, and don't ask again for firebase deploy in this folder"),
        ("shop", 3) => permission("sample-migrate", &["Edit file", "db/migrations/0042_orders.sql", "+ALTER TABLE orders ADD COLUMN paid_at timestamptz;"], "Yes, and don't ask again this session"),
        ("api", 1) => json!({"id": "sample-merge", "kind": "dialog", "title": "Gộp PR #218 trước hay chờ QA xong?", "body": ["The master asks", "PR #218 đã qua review. QA đang chạy, còn khoảng 20 phút."], "options": [
            {"n": 1, "text": "Gộp ngay", "cursor": true}, {"n": 2, "text": "Chờ QA xong", "cursor": false}]}),
        _ => return None,
    })
}

fn asking(mut p: Value, window: &str) -> Value {
    if let Some(a) = ask_of(window, p["pane"].as_u64().unwrap_or(0)) {
        p["line"] = if a["kind"] == "permission" { a["body"][1].clone() } else { a["title"].clone() };
        p["ui"] = if a["kind"] == "permission" { "permission".into() } else { "dialog".into() };
        p["ask"] = a;
    }
    p
}

fn item(id: &str, kind: &str, text: &str, due: &str) -> Value {
    json!({"id": id, "kind": kind, "text": text, "since": "", "due": due})
}

fn user(text: &str) -> Value {
    json!({"k": "user", "text": text})
}
fn said(text: &str) -> Value {
    json!({"k": "assistant", "text": text})
}
fn tool(id: &str, name: &str, cat: &str, target: &str, input: &str) -> Value {
    json!({"k": "tool", "id": id, "name": name, "cat": cat, "target": target, "input": input})
}
fn result(id: &str, text: &str) -> Value {
    json!({"k": "result", "id": id, "text": text, "err": false})
}

fn chat(window: &str, pane: u64, name: &str) -> Vec<Value> {
    match (window, pane) {
        ("shop", 2) => vec![
            user("Build bản web rồi đưa lên hosting"),
            said("Bản build sạch, 0 cảnh báo. Bước cuối là đưa lên hosting."),
            tool("t1", "Bash", "run", "npm run build", "npm run build"),
            result("t1", "built in 12s, 0 warnings"),
        ],
        ("shop", 4) => vec![
            user("Test giỏ hàng đang đỏ ở bước tính thuế, sửa giúp anh nhé"),
            said("Lỗi nằm ở phép làm tròn: `sum` bị đổi sang `f32` rồi mới nhân thuế, nên đơn trên 16 triệu lệch **1 đồng**."),
            tool("r1", "Read", "read", "cart.rs", "src/cart.rs"),
            result("r1", "fn total(lines: &[u64]) -> u64 {"),
            tool("r2", "Read", "read", "tax.rs", "src/tax.rs"),
            result("r2", "pub const VAT: u64 = 8;"),
            tool("b1", "Bash", "run", "cargo test -p price", "cargo test -p price"),
            result("b1", "1 failed"),
            tool("b2", "Bash", "run", "git diff --stat", "git diff --stat"),
            result("b2", ""),
            tool("b3", "Bash", "run", "rg f32 src", "rg f32 src"),
            result("b3", "src/cart.rs:42: sum as f32 * 1.08"),
            json!({"k": "tool", "id": "e1", "name": "Edit", "cat": "edit", "target": "cart.rs", "input": "src/cart.rs", "diff": {"path": "src/cart.rs", "add": 2, "del": 1, "rows": [
                [" ", 41, "let sum = lines.iter().sum();"], ["-", 42, "sum as f32 * 1.08"], ["+", 42, "// VND has no minor unit"], ["+", 43, "(sum * 108 + 50) / 100"], [" ", 44, "}"]]}}),
            result("e1", "The file src/cart.rs has been updated."),
            said("Đã chuyển sang số nguyên. Đang chạy lại 48 test thanh toán."),
            json!({"k": "tool", "id": "p1", "name": "TodoWrite", "cat": "todo", "todos": [{"text": "Tái hiện lỗi làm tròn", "status": "completed"}, {"text": "Sửa cart.rs", "status": "completed"},
                {"text": "Chạy lại toàn bộ test thanh toán", "status": "in_progress"}, {"text": "Báo kết quả cho master", "status": "pending"}]}),
        ],
        ("api", 1) => vec![user("Đợt này gộp hết PR đã review nhé"), said("PR #218 đã qua review nhưng QA chưa xong. Em hỏi lại cho chắc.")],
        _ => vec![user("Tiến độ thế nào?"), said(&format!("{name}: đang làm, sẽ báo khi xong."))],
    }
}

fn keyed(mut entries: Vec<Value>, from: usize) -> Vec<Value> {
    for (n, e) in entries.iter_mut().enumerate() {
        e["o"] = (from + n).into();
        e["i"] = 0.into();
    }
    entries
}

impl Window {
    fn new(mac: &'static str, id: &'static str, name: &'static str, panes: Vec<Value>, items: Value, done: Value) -> Window {
        let feeds = panes.iter().map(|p| (p["pane"].as_u64().unwrap(), keyed(chat(id, p["pane"].as_u64().unwrap(), p["name"].as_str().unwrap()), 0))).collect();
        Window { mac, id, name, panes: panes.into_iter().map(|p| asking(p, id)).collect(), items, done, feeds }
    }
    fn state(&self, now: u64) -> Value {
        json!({"id": self.id, "kind": "window", "name": self.name, "path": format!("~/Projects/{}", self.name), "at": now, "master_pane": 1,
               "panes": self.panes, "items": self.items, "done": self.done})
    }
    fn pane(&mut self, n: u64) -> Option<&mut Value> {
        self.panes.iter_mut().find(|p| p["pane"] == n)
    }
    fn set(&mut self, n: u64, ui: &str, line: &str, ask: Value) {
        if let Some(p) = self.pane(n) {
            (p["ui"], p["line"], p["ask"], p["since_ms"]) = (ui.into(), line.into(), ask, 0.into());
        }
    }
    fn append(&mut self, n: u64, entry: Value) {
        if let Some((_, f)) = self.feeds.iter_mut().find(|(p, _)| *p == n) {
            let mut e = entry;
            e["o"] = f.len().into();
            e["i"] = 0.into();
            f.push(e);
        }
    }
}

impl Default for Sample {
    fn default() -> Self {
        Self::new()
    }
}

impl Sample {
    pub fn new() -> Sample {
        let shop = Window::new(
            "sample-mbp",
            "shop",
            "shop-app",
            vec![
                pane(1, "Master", "busy", MIN, "Đang chờ 2 worker trả kết quả rồi mới gộp"),
                pane(2, "publish-build", "idle", 2 * MIN, ""),
                pane(3, "schema-migrate", "idle", 6 * MIN, ""),
                pane(4, "checkout-tests", "busy", 1000, "Sửa làm tròn tiền trong cart.rs"),
                pane(5, "price-api", "busy", 18_000, "Running cargo test -p price"),
                pane(6, "copy-review", "idle", 23 * MIN, "Xong: 12 chuỗi đã rà, 3 chuỗi cần chốt"),
            ],
            json!([item("i1", "asks", "Chốt giá ship cho đơn dưới 200k", "today"), item("i2", "waiting", "Khoá API bản đồ từ đối tác", "tomorrow"), item("i3", "later", "Đổi icon màn hình trống", "")]),
            json!([{"name": "icon-export", "summary": "Exported 24 icons", "how": "stopped"}]),
        );
        let docs = Window::new(
            "sample-mbp",
            "docs",
            "docs-site",
            vec![pane(1, "Master", "busy", MIN, "Chờ 3 worker"), pane(2, "api-pages", "busy", MIN, "Viết trang API"), pane(3, "search", "busy", 2 * MIN, "Đánh chỉ mục tìm kiếm"), pane(4, "screenshots", "busy", 4 * MIN, "Chụp lại ảnh")],
            json!([item("i4", "waiting", "Ảnh chụp màn hình bản mới", "26 Dec")]),
            json!([]),
        );
        let levels = Window::new(
            "sample-mbp",
            "levels",
            "game-levels",
            vec![pane(1, "Master", "idle", 14 * MIN, "Xong việc của hôm nay"), pane(2, "level-editor", "idle", 14 * MIN, "Đã thêm 4 màn"), pane(3, "balance", "idle", 31 * MIN, "Đã chỉnh độ khó")],
            json!([]),
            json!([]),
        );
        let api = Window::new(
            "sample-mini",
            "api",
            "api-v2",
            vec![pane(1, "Master", "idle", 11 * MIN, ""), pane(2, "rate-limit", "busy", 2 * MIN, "Viết test cho giới hạn 429"), pane(3, "migrate-ci", "busy", 5 * MIN, "Chạy CI trên nhánh release"), pane(4, "changelog", "idle", 40 * MIN, "Đã viết xong changelog")],
            json!([item("i5", "asks", "Gộp PR #218 trước hay chờ QA?", "today"), item("i6", "waiting", "CI của nhánh release", "today")]),
            json!([]),
        );
        let infra = Window::new("sample-studio", "infra", "infra", vec![pane(1, "Master", "idle", 120 * MIN, "Last known: 2 workers idle"), pane(2, "dns", "idle", 130 * MIN, "Đã đổi bản ghi"), pane(3, "backup", "idle", 140 * MIN, "Đã kiểm tra bản sao lưu")], json!([]), json!([]));
        Sample { windows: vec![shop, docs, levels, api, infra], refused: false }
    }

    /// The windows of a Mac, as `master` events carry them.
    pub fn masters(&self, mac: &str, now: u64) -> Vec<Value> {
        self.windows.iter().filter(|w| w.mac == mac).map(|w| w.state(now)).collect()
    }

    pub fn request(&mut self, mac: &str, req: &Value, now: u64) -> Done {
        let op = req["op"].as_str().unwrap_or("");
        let rid = req["rid"].clone();
        let done = |mut reply: Value, changed: Option<Value>, later: Option<(u64, String, u64)>| {
            reply["ev"] = "reply".into();
            reply["rid"] = rid.clone();
            if reply["ok"].is_null() {
                reply["ok"] = true.into();
            }
            Done { reply, changed, later }
        };
        let no = |code: &str, error: &str| done(json!({"ok": false, "code": code, "error": error}), None, None);
        let n = req["pane"].as_u64().unwrap_or(0);
        let wanted = req["master"].as_str().unwrap_or("");
        let Some(w) = self.windows.iter_mut().find(|w| w.mac == mac && w.id == wanted) else {
            return match op {
                "push_register" | "rename" | "logout" | "view_only" => done(json!({}), None, None),
                _ => no("gone", "no such window"),
            };
        };
        let Some(p) = w.pane(n).map(|p| p.clone()) else { return no("no_pane", "no such pane") };
        match op {
            "feed" => {
                let feed = w.feeds.iter().find(|(x, _)| *x == n).map(|(_, f)| f.clone()).unwrap_or_default();
                let after = req["after"].as_u64();
                let items: Vec<Value> = feed.iter().filter(|e| after.is_none_or(|a| e["o"].as_u64() >= Some(a))).cloned().collect();
                done(json!({"items": items, "offset": feed.len(), "reset": after.is_none(), "more": false, "start": 0}), None, None)
            }
            "screen" => done(json!({"rows": ["$ cargo test -p price", "running 48 tests", p["line"].clone()]}), None, None),
            "commands" => done(json!({"items": [{"n": "/compact", "d": "Summarise the conversation so far"}, {"n": "/clear", "d": "Start a new conversation"}, {"n": "/model", "d": "Choose the model"}, {"n": "/review", "d": "Review the current diff"}]}), None, None),
            "send" => {
                if p["ask"].is_object() {
                    return no("dialog", "a question is open");
                }
                if p["ui"] == "busy" && req["queue"] != true {
                    return no("busy", "the pane is working");
                }
                let mut text = req["text"].as_str().unwrap_or("").to_string();
                // pictures alone say so: a message with no words would be an empty bubble
                let pictures = req["images"].as_array().map_or(0, Vec::len);
                if text.is_empty() && pictures > 0 {
                    text = format!("{pictures} photo{}", if pictures == 1 { "" } else { "s" });
                }
                let text = text.as_str();
                w.append(n, user(text));
                w.append(n, said("Đã nhận."));
                w.set(n, "busy", text, Value::Null);
                let changed = w.state(now);
                done(json!({"result": {"delivered": true}}), Some(changed), Some((3000, w.id.to_string(), n)))
            }
            "keys" => {
                if p["ask"].is_object() && req["ask"] != p["ask"]["id"] {
                    return no("dialog", "the question changed");
                }
                done(json!({}), None, None)
            }
            "answer" => {
                let id = p["ask"]["id"].clone();
                let choice = req["choice"].as_u64().unwrap_or(u64::MAX);
                let options = p["ask"]["options"].as_array().map_or(0, Vec::len) as u64;
                if id.is_null() || req["ask"] != id || choice >= options {
                    return no("dialog", "the question changed");
                }
                if w.id == "shop" && n == 3 && !self.refused {
                    self.refused = true;
                    let other = permission("sample-migrate-2", &["Edit file", "db/migrations/0042_orders.sql", "+DROP TABLE orders_old;"], "Yes, and don't ask again this session");
                    w.set(n, "permission", "db/migrations/0042_orders.sql", other);
                    let changed = w.state(now);
                    return done(json!({"ok": false, "code": "dialog", "error": "the question changed"}), Some(changed), None);
                }
                let picked = p["ask"]["options"][choice as usize]["text"].as_str().unwrap_or("").to_string();
                let refused = picked.starts_with("No,");
                w.append(n, json!({"k": "note", "text": format!("You answered: {picked}")}));
                w.set(n, if refused { "idle" } else { "busy" }, if refused { "Waiting for what to do instead" } else { "Working" }, Value::Null);
                let changed = w.state(now);
                done(json!({}), Some(changed), Some((10_000, w.id.to_string(), n)))
            }
            "push_register" | "rename" | "logout" | "view_only" => done(json!({}), None, None),
            _ => no("unknown_op", "unknown request"),
        }
    }

    /// The while is over: a question comes back, a turn ends. The window as it is now.
    pub fn later(&mut self, window: &str, n: u64, now: u64) -> Option<(&'static str, Value)> {
        let w = self.windows.iter_mut().find(|w| w.id == window)?;
        match ask_of(w.id, n) {
            Some(a) => {
                let line = if a["kind"] == "permission" { a["body"][1].as_str() } else { a["title"].as_str() }.unwrap_or("").to_string();
                let ui = if a["kind"] == "permission" { "permission" } else { "dialog" };
                w.set(n, ui, &line, a)
            }
            None => w.set(n, "idle", "Xong", Value::Null),
        }
        Some((w.mac, w.state(now)))
    }
}
