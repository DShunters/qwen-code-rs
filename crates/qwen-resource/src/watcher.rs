//! Lightweight polling watcher for resource directories.
//!
//! The watcher never follows symlinks and reports a coarse "something changed"
//! signal; consumers rebuild full snapshots on change.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Tracks modification fingerprints of files under watched roots.
#[derive(Debug, Default)]
pub struct PollingWatcher {
    roots: Vec<PathBuf>,
    snapshot: BTreeMap<PathBuf, Option<SystemTime>>,
}

impl PollingWatcher {
    /// Creates a watcher for the given roots.
    pub const fn new(roots: Vec<PathBuf>) -> Self {
        Self {
            roots,
            snapshot: BTreeMap::new(),
        }
    }

    /// Captures the current state and returns true if it changed since the last call.
    pub fn poll_changed(&mut self) -> bool {
        let current = collect(&self.roots);
        let changed = current != self.snapshot && !self.snapshot.is_empty();
        self.snapshot = current;
        changed
    }

    /// Number of tracked paths.
    pub fn tracked_paths(&self) -> usize {
        self.snapshot.len()
    }
}

fn collect(roots: &[PathBuf]) -> BTreeMap<PathBuf, Option<SystemTime>> {
    let mut out = BTreeMap::new();
    for root in roots {
        walk(root, 0, &mut out);
    }
    out
}

fn walk(path: &Path, depth: usize, out: &mut BTreeMap<PathBuf, Option<SystemTime>>) {
    if depth > 8 {
        return;
    }
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() {
        return;
    }
    out.insert(path.to_path_buf(), metadata.modified().ok());
    if metadata.is_dir()
        && let Ok(entries) = fs::read_dir(path)
    {
        for entry in entries.flatten() {
            walk(&entry.path(), depth + 1, out);
        }
    }
}
