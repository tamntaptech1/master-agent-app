//! Lane G: the two tools of a worker's claude, `ask_master` and `report`. Each leaves two records for the master side (lane D's events lane
//! reads them; nothing here talks to the master's pane):
//!
//! * `<notes>/focus/<id>/agents/<worker>.md`: the skill's own "a worker's written question or handoff note" file (sweep.py reports it
//!   as QUESTION once per change of its mtime). Each call appends a `## <time> question|report` section.
//! * `<notes>/focus/<id>/state/worker-events.jsonl`: one JSON line per call, `{"type":"question"|"report","ts","worker","focus","text","file"}`
//!   (the machine-readable twin; append-only, one write per line).
//!
//! Text is redacted before it is written. A worker reaches its focus through the notes (who owns its session), else its meta.json.
use crate::master_notes::NotesAdapter;
use crate::worker_files::folder;
use crate::worker_redact::redact;
use ma_proto::tool::{CallCtx, Role, ToolLayer, ToolOut};
use serde_json::Value;
use std::sync::Arc;

pub const TOOLS: &[&str] = &["ask_master", "report"];

/// LANE D SLOT: told at once when a worker asks or reports (the files above are the durable record, written first).
pub trait WorkerCalls: Send + Sync {
    fn question(&self, _worker: &str, _focus: &str, _text: &str) {}
    fn report(&self, _worker: &str, _focus: &str, _text: &str) {}
}

pub struct NoCalls;
impl WorkerCalls for NoCalls {}

pub struct AgentTools {
    ad: Arc<NotesAdapter>,
    m: Arc<ma_core::Manager>,
    calls: Arc<dyn WorkerCalls>,
}

fn fail(msg: impl std::fmt::Display) -> ToolOut {
    ToolOut::err(format!("ERROR\t{}", msg.to_string().replace('\n', " ")))
}

impl AgentTools {
    pub const TOOLS: &'static [&'static str] = TOOLS;

    pub fn new(ad: Arc<NotesAdapter>, m: Arc<ma_core::Manager>, calls: Arc<dyn WorkerCalls>) -> AgentTools {
        AgentTools { ad, m, calls }
    }

    /// (worker name, focus id) of the worker pane `ctx.pane`.
    fn who(&self, notes: &ma_notes::Notes, ctx: &CallCtx) -> Result<(String, String), String> {
        let name = self.m.pane(ctx.pane).map_err(|e| e.msg)?.name.clone();
        let dir = folder(&notes.root, &name).map_err(|e| e.0)?;
        let meta: Value = std::fs::read_to_string(dir.join("meta.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or_else(|| format!("pane {} ({name}) is not a worker of this window: no workers/{name}/meta.json", ctx.pane))?;
        let sid = meta["session_id"].as_str().unwrap_or("");
        let owner = crate::worker_notes::WorkerNotes::owner_of(&*self.ad, &format!("cli_{sid}")).or_else(|| crate::worker_notes::WorkerNotes::owner_of(&*self.ad, sid));
        let focus = owner.or_else(|| meta["focus"].as_str().filter(|f| !f.is_empty()).map(String::from)).ok_or_else(|| format!("worker {name} belongs to no focus"))?;
        Ok((name, focus))
    }

    fn write(&self, ctx: &CallCtx, kind: &'static str, text: &str) -> ToolOut {
        let notes = match self.ad.notes() {
            Ok(n) => n,
            Err(e) => return fail(e),
        };
        let text = redact(text.trim());
        if text.is_empty() {
            return fail(format!("{kind} needs text"));
        }
        let (name, focus) = match self.who(&notes, ctx) {
            Ok(x) => x,
            Err(e) => return fail(e),
        };
        if !ma_notes::focus::valid_focus_id(&focus) {
            return fail(format!("not a focus id: {focus}"));
        }
        let ts = notes.clock.now_iso();
        let rel = format!("focus/{focus}/agents/{name}.md");
        let file = notes.root.join(&rel);
        let section = format!("## {ts} {kind}\n{text}\n\n");
        let written = (|| -> std::io::Result<()> {
            use std::io::Write;
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::OpenOptions::new().append(true).create(true).open(&file)?.write_all(section.as_bytes())
        })();
        if let Err(e) = written {
            return fail(format!("cannot write {}: {e}", file.display()));
        }
        let record = ma_notes::json!({"type": kind, "ts": ts, "worker": name, "focus": focus, "text": text, "file": rel});
        if let Err(e) = ma_notes::pyjson::append_line(&notes.root.join("focus").join(&focus).join("state/worker-events.jsonl"), &record) {
            return fail(e);
        }
        if kind == "question" {
            self.calls.question(&name, &focus, &text);
        } else {
            self.calls.report(&name, &focus, &text);
        }
        let (tag, tail) = if kind == "question" {
            ("ASKED", "the master gets it as an event; end your turn, its answer is typed into this session")
        } else {
            ("REPORTED", "the master gets it as an event")
        };
        ToolOut::ok(format!("{tag}\t{name}\t{rel}\t{tail}"))
    }
}

impl ToolLayer for AgentTools {
    fn call(&self, ctx: &CallCtx, name: &str, args: &Value) -> ToolOut {
        if ctx.role != Role::Worker {
            return fail(format!("{name} is a tool of a worker"));
        }
        let get = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
        match name {
            "ask_master" => self.write(ctx, "question", get("question")),
            "report" => self.write(ctx, "report", get("text")),
            other => fail(format!("{other}: not a worker tool of this layer")),
        }
    }
}
