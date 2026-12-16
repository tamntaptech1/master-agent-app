//! The one user preference of the window: how the worker side is arranged (grid or rail), kept in `ui.toml` next to
//! commands.toml. One line, `arrange = "rail"`; a missing or unreadable file means the grid.
use crate::layout::Arrange;
use std::path::Path;

pub fn parse(text: &str) -> Arrange {
    let v = text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == "arrange").map(|(_, v)| v.trim().trim_matches('"').to_string());
    if v.as_deref() == Some("rail") { Arrange::Rail } else { Arrange::Grid }
}

pub fn load(path: Option<&Path>) -> Arrange {
    path.and_then(|p| std::fs::read_to_string(p).ok()).map_or(Arrange::Grid, |t| parse(&t))
}

pub fn save(path: &Path, a: Arrange) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("arrange = \"{}\"\n", if a == Arrange::Rail { "rail" } else { "grid" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_means_grid() {
        assert_eq!(parse("arrange = \"rail\"\n"), Arrange::Rail);
        assert_eq!(parse("# x\narrange=\"rail\""), Arrange::Rail);
        for t in ["", "arrange = \"grid\"", "arrange = 7", "\u{0}\u{1}garbage", "rail", "arrange"] {
            assert_eq!(parse(t), Arrange::Grid, "{t:?}");
        }
        assert_eq!(load(Some(Path::new("/nonexistent/ui.toml"))), Arrange::Grid);
    }
}
