//! The user preferences of the window, kept in `ui.toml` next to commands.toml, one `key = value` per line: how the worker side is arranged
//! (`arrange = "rail"`; a missing or unreadable file means the grid) and, for the updater, `auto_update`. A write replaces its own line and keeps
//! every other (ma_update::settings).
use crate::layout::Arrange;
use std::path::Path;

pub fn parse(text: &str) -> Arrange {
    if ma_update::settings::get_in(text, "arrange").as_deref() == Some("rail") { Arrange::Rail } else { Arrange::Grid }
}

pub fn load(path: Option<&Path>) -> Arrange {
    path.and_then(|p| std::fs::read_to_string(p).ok()).map_or(Arrange::Grid, |t| parse(&t))
}

pub fn save(path: &Path, a: Arrange) -> std::io::Result<()> {
    ma_update::settings::set(path, "arrange", if a == Arrange::Rail { "\"rail\"" } else { "\"grid\"" })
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

    #[test]
    fn saving_the_arrangement_keeps_the_other_keys_and_lines() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config/ui.toml");
        save(&p, Arrange::Rail).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "arrange = \"rail\"\n");
        std::fs::write(&p, "# mine\nauto_update = false\narrange = \"rail\"\nextra = 1\n").unwrap();
        save(&p, Arrange::Grid).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "# mine\nauto_update = false\narrange = \"grid\"\nextra = 1\n", "auto_update survives the window's own write");
        assert_eq!(load(Some(&p)), Arrange::Grid);
        ma_update::settings::set(&p, "auto_update", "true").unwrap();
        assert_eq!(load(Some(&p)), Arrange::Grid, "and the updater's write keeps arrange");
    }
}
