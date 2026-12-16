//! The tool layer a window has until the lanes land: `master_status` answers from the panes, every other tool says it is not
//! implemented. Lanes replace it per tool in `tool_layer()` of main.rs through `ma_proto::tool::Router`.
use ma_core::Manager;
use ma_proto::tool::{CallCtx, ToolLayer, ToolOut};
use serde_json::Value;
use std::sync::Arc;

pub struct StubTools {
    m: Arc<Manager>,
}

impl StubTools {
    pub fn new(m: Arc<Manager>) -> Self {
        StubTools { m }
    }
}

impl ToolLayer for StubTools {
    fn call(&self, ctx: &CallCtx, name: &str, _args: &Value) -> ToolOut {
        if name != "master_status" {
            return ToolOut::err(format!("{name}: not implemented yet"));
        }
        let panes = self.m.panes();
        let mut out = format!("STATUS\tstub\tpanes={}\tcaller={}\tpane={}", panes.len(), ctx.role.as_str(), ctx.pane);
        let master = self.m.master.load(std::sync::atomic::Ordering::SeqCst);
        for p in panes {
            let s = p.state();
            out.push_str(&format!(
                "\nPANE\t{}\t{}\t{}\t{}\t{}\tmcp={}",
                p.id,
                p.name,
                if p.id == master { "master" } else { "worker" },
                s["proc"].as_str().unwrap_or("?"),
                s["ui"].as_str().unwrap_or("?"),
                s["mcp"]
            ));
        }
        ToolOut::ok(out)
    }
}
