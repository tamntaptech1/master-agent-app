//! What the hub says, as the app keeps it. Unknown fields are ignored; missing ones have their empty value.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Opt {
    /// null for a choice the Mac's screen does not number (a trust dialog's).
    pub n: Option<u64>,
    pub text: String,
    pub cursor: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Ask {
    pub id: String,
    /// `permission`, `trust`, `dialog`, `held`.
    pub kind: String,
    pub title: String,
    pub body: Vec<String>,
    pub options: Vec<Opt>,
    /// `cut`, `redacted` or `unseen`: the Mac cannot show this phone all that an answer would approve. It may only cancel.
    pub blind: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Pane {
    pub pane: u64,
    pub name: String,
    pub role: String,
    pub proc: String,
    pub ui: String,
    /// How long `ui` has been so, at the master's `at`.
    pub since_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub exit_status: Value,
    pub line: String,
    pub title: String,
    pub draft: Value,
    pub held: Value,
    pub chat: bool,
    pub ask: Option<Ask>,
    /// What the session runs on, as claude's status line says it; None from an older Mac, or before claude has said.
    pub model: Option<ModelUse>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelUse {
    pub id: String,
    pub name: String,
    pub effort: Option<String>,
}

/// One model the account offers, as the Mac lists it for a pane.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ModelChoice {
    pub value: String,
    pub id: String,
    pub name: String,
    pub desc: String,
    pub efforts: Vec<String>,
    /// listed under "More models"
    pub more: bool,
}

/// An effort level as claude writes it.
pub fn effort_name(e: &str) -> &str {
    match e {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "xHigh",
        "max" => "Max",
        other => other,
    }
}

impl Pane {
    pub fn alive(&self) -> bool {
        self.proc != "dead" && self.proc != "gone"
    }
    pub fn busy(&self) -> bool {
        self.alive() && self.ask.is_none() && matches!(self.ui.as_str(), "busy" | "starting")
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub id: String,
    /// `ask`, `wait`, `later`, as items.json holds them.
    pub kind: String,
    pub text: String,
    pub session: Value,
    pub worker: Value,
    pub since: String,
    pub due: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Done {
    pub name: String,
    pub summary: String,
    pub ended_ms: u64,
    pub how: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Master {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub path: String,
    /// The Mac's clock when it said this.
    pub at: u64,
    pub master_pane: u64,
    pub panes: Vec<Pane>,
    pub items: Vec<Item>,
    pub done: Vec<Done>,
    /// The phone's clock when this arrived.
    pub received: u64,
}

impl Master {
    pub fn pane(&self, n: u64) -> Option<&Pane> {
        self.panes.iter().find(|p| p.pane == n)
    }
    pub fn workers(&self) -> impl Iterator<Item = &Pane> {
        self.panes.iter().filter(|p| p.pane != self.master_pane)
    }
    /// How long ago the pane has been as it is, at `now` on the phone.
    pub fn age(&self, p: &Pane, now: u64) -> u64 {
        p.since_ms.or(p.ended_ms).unwrap_or(0) + now.saturating_sub(self.received)
    }
}

/// One line of a chat (`feed`), keyed by (`o`, `i`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub k: String,
    pub o: u64,
    pub i: u64,
    pub text: String,
    pub from: Value,
    pub id: String,
    pub name: String,
    pub cat: String,
    pub target: String,
    pub input: Value,
    pub diff: Value,
    pub todos: Value,
    pub ask: Value,
    /// a picture of a note, and those of a result: `{t, w, h, d}`
    pub pic: Value,
    pub pics: Value,
    pub err: bool,
    /// the text is only its beginning
    pub cut: bool,
    /// an answer that closed its turn
    pub end: bool,
}
