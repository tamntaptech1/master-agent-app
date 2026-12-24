//! The user preferences of the window, kept in `ui.toml` next to commands.toml, one `key = value` per line: how the worker side is arranged
//! (`arrange = "dashboard"`; a missing or unreadable file means the grid) and, for the updater, `auto_update`, for the notifications, `notify`. A write replaces its own line and keeps
//! every other (ma_update::settings). A file an older version wrote (`arrange = "rail"`) is read as the dashboard and left as it is.
use crate::layout::{Arrange, MasterAt};
use std::path::Path;

pub fn parse(text: &str) -> Arrange {
    match ma_update::settings::get_in(text, "arrange").as_deref() {
        Some("dashboard") | Some("rail") => Arrange::Dashboard,
        _ => Arrange::Grid,
    }
}

pub fn load(path: Option<&Path>) -> Arrange {
    path.and_then(|p| std::fs::read_to_string(p).ok()).map_or(Arrange::Grid, |t| parse(&t))
}

/// `master = "right" | "top" | "bottom"`: the side the master pane is on. Anything else, or no file: the left.
pub fn master_at(path: Option<&Path>) -> MasterAt {
    let word = path.and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| ma_update::settings::get_in(&t, "master").map(|v| v.to_string()));
    [MasterAt::Right, MasterAt::Top, MasterAt::Bottom].into_iter().find(|m| word.as_deref() == Some(m.name())).unwrap_or_default()
}

pub fn save_master_at(path: &Path, at: MasterAt) -> std::io::Result<()> {
    ma_update::settings::set(path, "master", &format!("\"{}\"", at.name()))
}

pub fn save(path: &Path, a: Arrange) -> std::io::Result<()> {
    ma_update::settings::set(path, "arrange", if a == Arrange::Dashboard { "\"dashboard\"" } else { "\"grid\"" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rail_reads_as_dashboard_and_garbage_means_grid() {
        assert_eq!(parse("arrange = \"dashboard\"\n"), Arrange::Dashboard);
        assert_eq!(parse("# x\narrange=\"dashboard\""), Arrange::Dashboard);
        assert_eq!(parse("arrange = \"rail\"\n"), Arrange::Dashboard, "a saved rail is the dashboard now");
        assert_eq!(parse("# x\narrange=\"rail\""), Arrange::Dashboard);
        for t in ["", "arrange = \"grid\"", "arrange = 7", "\u{0}\u{1}garbage", "rail", "dashboard", "arrange"] {
            assert_eq!(parse(t), Arrange::Grid, "{t:?}");
        }
        assert_eq!(load(Some(Path::new("/nonexistent/ui.toml"))), Arrange::Grid);
    }

    #[test]
    fn loading_a_rail_file_does_not_rewrite_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ui.toml");
        std::fs::write(&p, "# mine\narrange = \"rail\"\nauto_update = false\n").unwrap();
        assert_eq!(load(Some(&p)), Arrange::Dashboard);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "# mine\narrange = \"rail\"\nauto_update = false\n", "only the user's key or click writes");
    }

    #[test]
    fn the_master_is_at_the_left_until_the_user_moves_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ui.toml");
        assert_eq!((master_at(None), master_at(Some(&p))), (MasterAt::Left, MasterAt::Left));
        std::fs::write(&p, "arrange = \"dashboard\"\n").unwrap();
        for side in [MasterAt::Right, MasterAt::Top, MasterAt::Bottom, MasterAt::Left] {
            save_master_at(&p, side).unwrap();
            assert_eq!((master_at(Some(&p)), load(Some(&p))), (side, Arrange::Dashboard), "each key keeps the other");
        }
    }

    #[test]
    fn saving_the_arrangement_keeps_the_other_keys_and_lines() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config/ui.toml");
        save(&p, Arrange::Dashboard).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "arrange = \"dashboard\"\n");
        std::fs::write(&p, "# mine\nauto_update = false\narrange = \"rail\"\nextra = 1\n").unwrap();
        save(&p, Arrange::Grid).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "# mine\nauto_update = false\narrange = \"grid\"\nextra = 1\n", "auto_update survives the window's own write");
        assert_eq!(load(Some(&p)), Arrange::Grid);
        save(&p, Arrange::Dashboard).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "# mine\nauto_update = false\narrange = \"dashboard\"\nextra = 1\n", "a rail line is replaced by the user's own save");
        ma_update::settings::set(&p, "auto_update", "true").unwrap();
        assert_eq!(load(Some(&p)), Arrange::Dashboard, "and the updater's write keeps arrange");
    }
}
