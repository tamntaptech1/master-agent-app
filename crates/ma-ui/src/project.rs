//! The project folder and the branch of a worker's working directory, read from the files git keeps (no `git` process).
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Project {
    /// the repository's folder name (of the main checkout for a linked worktree); the folder itself outside a repository
    pub name: String,
    /// the branch checked out, or the commit's first 7 characters when none is; "" outside a repository
    pub branch: String,
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The git folder of the checkout at `root`: `.git` itself, or where the `.git` file of a linked worktree points.
fn git_dir(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    Some(root.join(text.strip_prefix("gitdir:")?.trim()))
}

pub fn of(cwd: &str) -> Project {
    let cwd = Path::new(cwd);
    if cwd.as_os_str().is_empty() {
        return Project::default();
    }
    let Some((root, git)) = cwd.ancestors().find_map(|a| git_dir(a).map(|g| (a, g))) else {
        return Project { name: name_of(cwd), branch: String::new() };
    };
    // a linked worktree's git folder is <main>/.git/worktrees/<name>
    let main = git.parent().filter(|p| p.ends_with(".git/worktrees")).and_then(|p| p.parent()?.parent());
    let head = std::fs::read_to_string(git.join("HEAD")).unwrap_or_default();
    let head = head.trim();
    let branch = match head.strip_prefix("ref: ") {
        Some(r) => r.strip_prefix("refs/heads/").unwrap_or(r).to_string(),
        None => head.chars().take(7).collect(),
    };
    Project { name: name_of(main.unwrap_or(root)), branch }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_checkout_a_worktree_and_a_plain_folder() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("app");
        std::fs::create_dir_all(repo.join(".git/worktrees/fix")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(repo.join(".git/worktrees/fix/HEAD"), "ref: refs/heads/fix/cut-lag\n").unwrap();
        let tree = d.path().join("app.worktrees/fix");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", repo.join(".git/worktrees/fix").display())).unwrap();
        let at = |p: &Path| of(p.to_str().unwrap());
        assert_eq!(at(&repo.join("src")), Project { name: "app".into(), branch: "main".into() });
        assert_eq!(at(&tree), Project { name: "app".into(), branch: "fix/cut-lag".into() });
        std::fs::write(repo.join(".git/HEAD"), "0123456789abcdef\n").unwrap();
        assert_eq!(at(&repo).branch, "0123456");
        std::fs::create_dir_all(d.path().join("notes")).unwrap();
        assert_eq!(at(&d.path().join("notes")), Project { name: "notes".into(), branch: String::new() });
        assert_eq!(of(""), Project::default());
    }
}
