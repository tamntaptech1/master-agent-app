//! The MCP `instructions` text (`instructions.md`, embedded) and the generated tool reference (`docs/p6/tools.md`).
//! Both are checked against [`ma_proto::tool::defs`] in `tests/docs.rs`, so neither can drift from the frozen tool surface.
use ma_proto::tool::{defs, Role};
use serde_json::Value;

/// What the MCP server sends as `instructions` (claude cuts them at 4096 chars; the limit here is [`MAX_BYTES`]).
pub const INSTRUCTIONS: &str = include_str!("../../../instructions.md");

/// The size limit of [`INSTRUCTIONS`] in bytes.
pub const MAX_BYTES: usize = 3072;

fn roles(roles: &[Role]) -> String {
    roles.iter().map(|r| r.as_str()).collect::<Vec<_>>().join(", ")
}

fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

/// Markdown reference of every tool: role, description, parameters. Generated from `defs()`; do not edit `docs/p6/tools.md` by hand
/// (refresh with `UPDATE_DOCS=1 cargo test -p ma-docs`).
pub fn tool_reference() -> String {
    let mut out = String::from(
        "# Tool reference\n\nGenerated from `ma_proto::tool::defs()` by `cargo test -p ma-docs` (refresh: `UPDATE_DOCS=1 cargo test -p ma-docs`). Do not edit by hand.\n\n\
         The MCP server is `master`, so a tool is called `mcp__master__<name>`.\n\n\
         | Tool | Callable by |\n| --- | --- |\n",
    );
    for d in defs() {
        out += &format!("| [`{0}`](#{0}) | {1} |\n", d.name, roles(d.roles));
    }
    for d in defs() {
        out += &format!("\n## {}\n\n{}\n\nCallable by: {}.\n\n", d.name, d.description, roles(d.roles));
        let sc = d.input_schema();
        let props = sc["properties"].as_object().cloned().unwrap_or_default();
        if props.is_empty() {
            out += "No parameters.\n";
            continue;
        }
        let required: Vec<&str> = sc["required"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        out += "| Parameter | Type | Required | Description |\n| --- | --- | --- | --- |\n";
        for (k, p) in &props {
            let ty = match p["type"].as_str().unwrap_or("?") {
                "array" => "array of string".to_string(),
                "string" if p["enum"].is_array() => {
                    let vals: Vec<&str> = p["enum"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
                    format!("one of {}", vals.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", "))
                }
                t => t.to_string(),
            };
            let req = if required.contains(&k.as_str()) { "yes" } else { "no" };
            out += &format!("| `{k}` | {} | {req} | {} |\n", cell(&ty), cell(p["description"].as_str().unwrap_or("")));
        }
    }
    out
}
