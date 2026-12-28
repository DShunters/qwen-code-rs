//! Cross-platform config/workspace path resolution and private file helpers.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// Environment variable overriding the user configuration directory.
pub const CONFIG_DIR_ENV: &str = "QWEN_CONFIG_DIR";
/// Environment variable overriding the project configuration directory name.
pub const PROJECT_CONFIG_DIR_ENV: &str = "QWEN_PROJECT_CONFIG_DIR";
/// Default user configuration directory name.
pub const DEFAULT_CONFIG_DIR_NAME: &str = ".qwen";
/// Default project configuration directory name.
pub const DEFAULT_PROJECT_CONFIG_DIR_NAME: &str = ".qwen";

/// Returns the current user's home directory.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Resolves the user configuration root (`~/.qwen` by default).
pub fn config_dir() -> PathBuf {
    if let Some(override_dir) = std::env::var_os(CONFIG_DIR_ENV).filter(|v| !v.is_empty()) {
        return PathBuf::from(override_dir);
    }
    home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(DEFAULT_CONFIG_DIR_NAME)
}

/// Resolves the project configuration directory for a workspace.
pub fn project_config_dir(workspace: &Path) -> PathBuf {
    let name = std::env::var(PROJECT_CONFIG_DIR_ENV)
        .ok()
        .filter(|v| !v.is_empty() && !v.contains('/') && !v.contains('\\') && v != "..")
        .unwrap_or_else(|| DEFAULT_PROJECT_CONFIG_DIR_NAME.to_string());
    workspace.join(name)
}

/// Creates a directory (and parents) with private permissions on Unix.
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::symlink_metadata(path)?;
        if metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to use symlinked directory: {}", path.display()),
            ));
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Writes bytes atomically to a file with restrictive permissions (`0600` on Unix).
///
/// Rejects symlinked targets and uses a unique temporary file in the same
/// directory followed by `fsync` and rename.
pub fn write_private_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && metadata.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to overwrite symlink: {}", path.display()),
        ));
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    ensure_private_dir(parent)?;
    let temp_path = parent.join(format!(
        ".{}.tmp-{}",
        file_name_or_default(path),
        Uuid::new_v4()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp_path)?;
    let write_result = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    #[cfg(unix)]
    {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

fn file_name_or_default(path: &Path) -> String {
    path.file_name().map_or_else(
        || "file".to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Expands a leading `~` against the current user's home directory.
pub fn expand_tilde(input: &str) -> PathBuf {
    if input == "~" {
        return home_dir().unwrap_or_else(|| PathBuf::from("~"));
    }
    if let Some(rest) = input.strip_prefix("~/")
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_sets_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested").join("secret.json");
        write_private_file_atomic(&target, b"{\"x\":1}").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"{\"x\":1}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn rejects_symlink_target() {
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let real = dir.path().join("real");
            fs::write(&real, b"old").unwrap();
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(write_private_file_atomic(&link, b"new").is_err());
            assert_eq!(fs::read(&real).unwrap(), b"old");
        }
    }
}
