use std::path::PathBuf;

use crate::agent::tools::fs::make_unified_diff;

#[derive(Debug, Clone)]
pub struct FileSnapshot {
    pub path: PathBuf,
    pub display_path: String,
    pub original: Option<String>,
    pub diff: String,
    pub timestamp: String,
    pub reverted: bool,
}

impl FileSnapshot {
    pub fn from_write(
        path: PathBuf,
        display_path: String,
        original: Option<String>,
        new_content: &str,
        timestamp: String,
    ) -> Self {
        let old_text = original.as_deref().unwrap_or("");
        let diff = make_unified_diff(old_text, new_content);
        Self {
            path,
            display_path,
            original,
            diff,
            timestamp,
            reverted: false,
        }
    }

    pub fn revert(&mut self) -> Result<String, String> {
        if self.reverted {
            return Err(format!("{} already reverted.", self.display_path));
        }
        match &self.original {
            Some(old) => {
                std::fs::write(&self.path, old)
                    .map_err(|e| format!("Failed to restore {}: {e}", self.display_path))?;
                self.reverted = true;
                Ok(format!("Reverted {}", self.display_path))
            }
            None => {
                if self.path.exists() {
                    std::fs::remove_file(&self.path)
                        .map_err(|e| format!("Failed to remove {}: {e}", self.display_path))?;
                }
                self.reverted = true;
                Ok(format!("Removed created file {}", self.display_path))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_reverts_edited_and_created_files() {
        let dir = std::env::temp_dir().join(format!("hydra_snap_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let p1 = dir.join("edit.txt");
        std::fs::write(&p1, "after").unwrap();
        let mut s1 = FileSnapshot::from_write(
            p1.clone(),
            "edit.txt".into(),
            Some("before".into()),
            "after",
            "01:00:00".into(),
        );
        assert!(s1.diff.contains("-before"));
        assert!(s1.diff.contains("+after"));
        assert!(s1.revert().is_ok());
        assert_eq!(std::fs::read_to_string(&p1).unwrap(), "before");

        let p2 = dir.join("new.txt");
        std::fs::write(&p2, "created").unwrap();
        let mut s2 = FileSnapshot::from_write(
            p2.clone(),
            "new.txt".into(),
            None,
            "created",
            "01:00:01".into(),
        );
        assert!(s2.revert().is_ok());
        assert!(!p2.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
