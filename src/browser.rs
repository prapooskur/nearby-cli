//! Filesystem navigation for the TUI picker. Queue selections survive directory changes.
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub directory: bool,
    pub bytes: u64,
}
pub struct Browser {
    pub directory: PathBuf,
    pub entries: Vec<Entry>,
    pub selected: usize,
    pub show_hidden: bool,
}
impl Browser {
    pub fn open(directory: impl AsRef<Path>) -> Result<Self> {
        let mut browser = Self {
            directory: directory.as_ref().to_owned(),
            entries: vec![],
            selected: 0,
            show_hidden: false,
        };
        browser.navigate(directory.as_ref())?;
        Ok(browser)
    }
    pub fn navigate(&mut self, directory: &Path) -> Result<()> {
        let directory = directory
            .canonicalize()
            .with_context(|| format!("open {}", directory.display()))?;
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&directory)
            .with_context(|| format!("read {}", directory.display()))?
        {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !self.show_hidden && name.starts_with('.') {
                continue;
            }
            // Follow valid symlinks for browsing; ignore broken links and special files.
            let Ok(metadata) = entry.path().metadata() else {
                continue;
            };
            if metadata.is_dir() || metadata.is_file() {
                entries.push(Entry {
                    path: entry.path(),
                    name,
                    directory: metadata.is_dir(),
                    bytes: metadata.len(),
                });
            }
        }
        entries.sort_by(|a, b| {
            b.directory
                .cmp(&a.directory)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        self.directory = directory;
        self.entries = entries;
        self.selected = 0;
        Ok(())
    }
    pub fn parent(&mut self) -> Result<()> {
        if let Some(parent) = self.directory.parent().map(Path::to_owned) {
            self.navigate(&parent)?;
        }
        Ok(())
    }
    pub fn move_by(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.entries.len().saturating_sub(1));
    }
    /// Enter folders; select/unselect files. Directories are never silently queued.
    pub fn activate(&mut self, queue: &mut Vec<PathBuf>) -> Result<()> {
        let Some(entry) = self.entries.get(self.selected).cloned() else {
            return Ok(());
        };
        if entry.directory {
            self.navigate(&entry.path)
        } else {
            Self::toggle(&entry.path, queue)
        }
    }
    pub fn toggle_selected(&self, queue: &mut Vec<PathBuf>) -> Result<()> {
        if let Some(entry) = self.entries.get(self.selected)
            && !entry.directory
        {
            Self::toggle(&entry.path, queue)?;
        }
        Ok(())
    }
    pub fn toggle_hidden(&mut self) -> Result<()> {
        self.show_hidden = !self.show_hidden;
        self.navigate(&self.directory.clone())
    }
    fn toggle(path: &Path, queue: &mut Vec<PathBuf>) -> Result<()> {
        let path = path.canonicalize()?;
        ensure!(path.is_file(), "selection is no longer a regular file");
        if let Some(index) = queue
            .iter()
            .position(|p| p.canonicalize().ok().as_ref() == Some(&path))
        {
            queue.remove(index);
        } else {
            ensure!(queue.len() < 1000, "file queue is full (1000 files)");
            queue.push(path);
        }
        Ok(())
    }
    /// Resolve each path once when the listing or queue changes. The TUI caches
    /// these flags so drawing and scrolling never perform filesystem lookups.
    pub fn selection_flags(&self, queue: &[PathBuf]) -> Vec<bool> {
        let selected: HashSet<_> = queue.iter().filter_map(|p| p.canonicalize().ok()).collect();
        self.entries
            .iter()
            .map(|entry| {
                !entry.directory
                    && entry
                        .path
                        .canonicalize()
                        .is_ok_and(|path| selected.contains(&path))
            })
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn selection_flags_match_aliases_without_duplicate_queue_entries() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("original");
        std::fs::write(&file, b"data").unwrap();
        std::fs::write(root.path().join("unselected"), []).unwrap();
        std::os::unix::fs::symlink(&file, root.path().join("alias")).unwrap();
        let mut browser = Browser::open(root.path()).unwrap();
        let mut queue = vec![root.path().join("./original")];
        let marked: Vec<_> = browser
            .entries
            .iter()
            .zip(browser.selection_flags(&queue))
            .filter(|(_, selected)| *selected)
            .map(|(entry, _)| entry.name.as_str())
            .collect();
        assert_eq!(marked, ["alias", "original"]);
        browser.selected = browser
            .entries
            .iter()
            .position(|e| e.name == "alias")
            .unwrap();
        browser.toggle_selected(&mut queue).unwrap();
        assert!(queue.is_empty());
        assert!(
            browser
                .selection_flags(&queue)
                .iter()
                .all(|selected| !selected)
        );
    }
    #[test]
    fn navigates_and_retains_multifile_selection() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("folder")).unwrap();
        std::fs::write(root.path().join("b.txt"), b"b").unwrap();
        std::fs::write(root.path().join(".hidden"), b"h").unwrap();
        std::fs::write(root.path().join("folder/a.txt"), b"a").unwrap();
        let mut b = Browser::open(root.path()).unwrap();
        let mut queue = vec![];
        assert!(b.entries[0].directory);
        assert_eq!(b.entries.len(), 2);
        b.move_by(1);
        b.toggle_selected(&mut queue).unwrap();
        assert_eq!(queue.len(), 1);
        b.move_by(-1);
        b.activate(&mut queue).unwrap();
        b.activate(&mut queue).unwrap();
        assert_eq!(queue.len(), 2);
        assert!(b.directory.ends_with("folder"));
        b.parent().unwrap();
        b.toggle_hidden().unwrap();
        assert_eq!(b.entries.len(), 3);
        b.selected = b.entries.iter().position(|e| e.name == "b.txt").unwrap();
        b.toggle_selected(&mut queue).unwrap();
        assert_eq!(queue.len(), 1);
        assert!(queue[0].ends_with("folder/a.txt"));
    }
    #[test]
    fn failed_navigation_preserves_current_directory() {
        let root = tempfile::tempdir().unwrap();
        let mut b = Browser::open(root.path()).unwrap();
        assert!(b.navigate(&root.path().join("missing")).is_err());
        assert_eq!(b.directory, root.path().canonicalize().unwrap());
        b.move_by(100);
        assert_eq!(b.selected, 0);
    }
}
