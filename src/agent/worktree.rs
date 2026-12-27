use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// Default gitignored files hydrated into isolated subagent worktrees when present.
pub const DEFAULT_HYDRATE_FILES: &[&str] = &[
    ".env",
    ".env.local",
    ".env.development",
    ".env.test",
    "google-services.json",
];

fn next_worktree_id() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Manages a temporary detached git worktree so parallel `Delegate` subagents
/// can edit and run builds/tests without touching the user's live working tree.
pub struct WorktreeGuard {
    source_repo: PathBuf,
    path: PathBuf,
    hydrated: Vec<String>,
    cleaned: bool,
}

impl WorktreeGuard {
    /// Creates a detached worktree at `HEAD` in the system temp directory and hydrates
    /// configured gitignored files from `source_cwd`.
    pub fn create(source_cwd: &Path, extra_copy_files: &[String]) -> Result<Self, String> {
        let root_out = Command::new("git")
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(source_cwd)
            .output()
            .map_err(|e| format!("Failed to invoke git: {e}"))?;
        if !root_out.status.success() {
            return Err("Not a git repository — cannot isolate worktree.".to_string());
        }
        let repo_root = PathBuf::from(String::from_utf8_lossy(&root_out.stdout).trim());

        let wt_dir = std::env::temp_dir().join(format!(
            "hydra_wt_{}_{}",
            std::process::id(),
            next_worktree_id()
        ));
        let wt_str = wt_dir.to_string_lossy().to_string();

        let add_out = Command::new("git")
            .args(["worktree", "add", "--detach", &wt_str, "HEAD"])
            .current_dir(&repo_root)
            .output()
            .map_err(|e| format!("Failed to create git worktree: {e}"))?;
        if !add_out.status.success() {
            let stderr = String::from_utf8_lossy(&add_out.stderr).trim().to_string();
            return Err(format!("git worktree add failed: {stderr}"));
        }

        let mut hydrated = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for rel in DEFAULT_HYDRATE_FILES
            .iter()
            .copied()
            .chain(extra_copy_files.iter().map(|s| s.as_str()))
        {
            let clean_rel = rel.trim();
            if clean_rel.is_empty() || !seen.insert(clean_rel.to_string()) {
                continue;
            }
            let src = repo_root.join(clean_rel);
            let dst = wt_dir.join(clean_rel);
            if src.is_file() && !dst.exists() {
                if let Some(parent) = dst.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::copy(&src, &dst).is_ok() {
                    hydrated.push(clean_rel.to_string());
                }
            }
        }

        // Map relative subdir if caller was inside a subdirectory of the repo.
        let sub_path = source_cwd
            .strip_prefix(&repo_root)
            .ok()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| wt_dir.join(p))
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| wt_dir.clone());

        Ok(Self {
            source_repo: repo_root,
            path: sub_path,
            hydrated,
            cleaned: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn hydrated_files(&self) -> &[String] {
        &self.hydrated
    }

    /// Returns a concise `git status --short` + capped `git diff` summary of worktree edits.
    pub fn diff_summary(&self) -> Option<String> {
        let status = Command::new("git")
            .args(["status", "--short"])
            .current_dir(&self.path)
            .output()
            .ok()?;
        let status_txt = String::from_utf8_lossy(&status.stdout).trim().to_string();
        if status_txt.is_empty() {
            return None;
        }
        let diff = Command::new("git")
            .args(["diff", "--stat"])
            .current_dir(&self.path)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        if diff.is_empty() {
            Some(status_txt)
        } else {
            Some(format!("{status_txt}\n{diff}"))
        }
    }

    /// Removes the temporary git worktree cleanly.
    pub fn cleanup(mut self) {
        self.cleanup_inner();
    }

    fn cleanup_inner(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        // Walk up to the worktree root (temp dir directly matching hydra_wt_*)
        let wt_root = self
            .path
            .ancestors()
            .find(|a| {
                a.file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.starts_with("hydra_wt_"))
                    .unwrap_or(false)
            })
            .unwrap_or(&self.path)
            .to_path_buf();
        let wt_str = wt_root.to_string_lossy().to_string();
        let _ = Command::new("git")
            .args(["worktree", "remove", "--force", &wt_str])
            .current_dir(&self.source_repo)
            .output();
        if wt_root.exists() {
            let _ = std::fs::remove_dir_all(&wt_root);
        }
    }
}

impl Drop for WorktreeGuard {
    fn drop(&mut self) {
        self.cleanup_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_hydrates_diffs_and_cleans_worktree() {
        let repo = std::env::temp_dir().join(format!("hydra_wt_repo_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();

        let ok_init = Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .status
            .success();
        if !ok_init {
            let _ = std::fs::remove_dir_all(&repo);
            return; // skip if git unavailable
        }
        let _ = Command::new("git")
            .args(["config", "user.email", "test@hydra.local"])
            .current_dir(&repo)
            .output();
        let _ = Command::new("git")
            .args(["config", "user.name", "Hydra Test"])
            .current_dir(&repo)
            .output();
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        std::fs::write(repo.join(".env"), "SECRET_KEY=demo\n").unwrap();
        let _ = Command::new("git")
            .args(["add", "README.md", ".gitignore"])
            .current_dir(&repo)
            .output();
        let _ = Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(&repo)
            .output();

        let wt = WorktreeGuard::create(&repo, &[]).expect("worktree should be created");
        assert!(wt.path().join("README.md").is_file());
        assert!(wt.path().join(".env").is_file());
        assert!(wt.hydrated_files().iter().any(|f| f == ".env"));

        std::fs::write(wt.path().join("README.md"), "modified\n").unwrap();
        let summary = wt.diff_summary().expect("expected diff summary");
        assert!(summary.contains("README.md"));

        let wt_path = wt.path().to_path_buf();
        wt.cleanup();
        assert!(!wt_path.exists());
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "hello\n");

        let _ = std::fs::remove_dir_all(&repo);
    }
}
