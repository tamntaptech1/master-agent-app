//! The master-side tool layer. Lane C: the worker tools (worker_start/send/read/stop/view, focus) on the ma-core Manager.
pub mod worker;
pub mod worker_files;
pub mod worker_hints;
pub mod worker_notes;
pub mod worker_redact;
pub mod worker_text;
pub mod worker_tools;
pub mod worker_transcript;

pub use worker::{QuoteGate, WorkerCfg, WorkerEvents, WorkerLayer};
pub use worker_notes::{FakeNotes, WorkerNotes};
