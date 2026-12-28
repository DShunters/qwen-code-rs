//! File-backed resource discovery with scope, trust, and symlink protections.

pub mod watcher;

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use qwen_types::paths::home_dir;
use serde::{Deserialize, Serialize};

/// Maximum bytes read from a resource file.
pub const MAX_RESOURCE_BYTES: u64 = 512 * 1024;

/// Resource errors.
#[derive(Debug, thiserror::Error)]
pub enum ResourceError {
    /// Filesystem error.
    #[error("resource I/O error for {path}: {source}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// Invalid frontmatter or oversized file.
    #[error("invalid resource {path}: {reason}")]
    Invalid {
        /// Path involved.
        path: PathBuf,
        /// Reason.
        reason: String,
    },
}

/// Resource scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceSource {
    /// Workspace/project scope.
    Project,
    /// User scope.
    User,
    /// Compatibility `.agents` directory.
    UserCompatibility,
}

/// A parsed markdown resource document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDocument {
    /// Frontmatter key/value pairs.
    pub frontmatter: BTreeMap<String, String>,
    /// Markdown body after frontmatter.
    pub body: String,
}

/// Load error associated with one resource file (non-fatal).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadError {
    /// File path.
    pub path: String,
    /// Diagnostic message.
    pub message: String,
}

/// A discovered skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    /// Skill name.
    pub name: String,
    /// Skill description.
    pub description: String,
    /// Skill markdown body.
    pub body: String,
    /// Source file path.
    pub path: String,
    /// Scope.
    pub source: ResourceSource,
}

/// A discovered agent definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDefinition {
    /// Agent name.
    pub name: String,
    /// Agent description.
    pub description: String,
    /// Agent instructions body.
    pub body: String,
    /// Optional model override.
    pub model: Option<String>,
    /// Optional tool allowlist.
    pub tools: Vec<String>,
    /// Source file path.
    pub path: String,
    /// Scope.
    pub source: ResourceSource,
}

/// A discovered output style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputStyle {
    /// Style name.
    pub name: String,
    /// Style description.
    pub description: String,
    /// Style markdown body.
    pub body: String,
    /// Source file path.
    pub path: String,
    /// Scope.
    pub source: ResourceSource,
}

/// Snapshot of loaded resources and diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceSnapshot<T> {
    /// Discovered items.
    pub items: Vec<T>,
    /// Non-fatal load errors.
    pub errors: Vec<LoadError>,
}

impl<T> Default for ResourceSnapshot<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            errors: Vec::new(),
        }
    }
}

/// Options controlling resource discovery.
#[derive(Debug, Clone)]
pub struct ResourceOptions {
    /// User config directory (usually `~/.qwen`).
    pub user_config_dir: PathBuf,
    /// Workspace root.
    pub workspace: PathBuf,
    /// Whether the workspace is trusted.
    pub trusted: bool,
    /// Load compatibility `.agents/skills` directories.
    pub load_from_agents_dir: bool,
    /// Optional home override (for tests).
    pub home_dir: Option<PathBuf>,
}

impl ResourceOptions {
    /// Builds options with the process home directory.
    pub fn new(user_config_dir: PathBuf, workspace: PathBuf, trusted: bool) -> Self {
        Self {
            user_config_dir,
            workspace,
            trusted,
            load_from_agents_dir: false,
            home_dir: home_dir(),
        }
    }

    fn effective_home(&self) -> Option<PathBuf> {
        self.home_dir.clone().or_else(home_dir)
    }

    fn is_workspace_home(&self) -> bool {
        let Some(home) = self.effective_home() else {
            return false;
        };
        let workspace =
            fs::canonicalize(&self.workspace).unwrap_or_else(|_| self.workspace.clone());
        let home = fs::canonicalize(&home).unwrap_or(home);
        workspace == home
    }
}

/// Parses YAML-like frontmatter (`---` delimited simple key/value pairs).
pub fn parse_frontmatter(content: &str) -> Result<ParsedDocument, String> {
    let normalized = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = normalized.lines().peekable();
    if lines.peek().map(|line| line.trim_end()) != Some("---") {
        return Ok(ParsedDocument {
            frontmatter: BTreeMap::new(),
            body: normalized.to_string(),
        });
    }
    lines.next();
    let mut frontmatter = BTreeMap::new();
    let mut closed = false;
    let mut consumed_body_start = 0usize;
    let mut first = true;
    for line in normalized.split_inclusive('\n') {
        if first {
            first = false;
            consumed_body_start += line.len();
            continue;
        }
        let line_no_newline = line.trim_end_matches(['\n', '\r']);
        if line_no_newline == "---" {
            closed = true;
            consumed_body_start += line.len();
            break;
        }
        consumed_body_start += line.len();
        let trimmed = line_no_newline.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let key = key.trim().to_ascii_lowercase();
            let value = unquote(value.trim());
            if key.is_empty() {
                return Err("empty frontmatter key".to_string());
            }
            frontmatter.insert(key, value);
        } else {
            return Err(format!("invalid frontmatter line: {trimmed}"));
        }
    }
    if !closed {
        return Err("unterminated frontmatter".to_string());
    }
    let body = normalized
        .get(consumed_body_start..)
        .unwrap_or_default()
        .trim_start_matches(['\r', '\n'])
        .to_string();
    Ok(ParsedDocument { frontmatter, body })
}

fn unquote(value: &str) -> String {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

fn read_limited(path: &Path) -> Result<String, ResourceError> {
    let metadata = fs::symlink_metadata(path).map_err(|source| ResourceError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(ResourceError::Invalid {
            path: path.to_path_buf(),
            reason: "refusing to read symlinked resource file".to_string(),
        });
    }
    if !metadata.file_type().is_file() {
        return Err(ResourceError::Invalid {
            path: path.to_path_buf(),
            reason: "resource is not a regular file".to_string(),
        });
    }
    if metadata.len() > MAX_RESOURCE_BYTES {
        return Err(ResourceError::Invalid {
            path: path.to_path_buf(),
            reason: format!("resource exceeds {MAX_RESOURCE_BYTES} bytes"),
        });
    }
    fs::read_to_string(path).map_err(|source| ResourceError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn list_dir_sorted(path: &Path) -> Result<Vec<PathBuf>, io::Error> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing symlinked resource directory",
        ));
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(path)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    Ok(entries)
}

/// Loads skill candidates from project and user scopes.
pub fn load_skills(options: &ResourceOptions) -> ResourceSnapshot<Skill> {
    let mut snapshot = ResourceSnapshot::default();
    let mut seen_canonical = HashSet::new();
    let mut roots: Vec<(PathBuf, ResourceSource)> = Vec::new();
    if options.trusted && !options.is_workspace_home() {
        if options.load_from_agents_dir {
            roots.push((
                options.workspace.join(".agents").join("skills"),
                ResourceSource::Project,
            ));
        }
        roots.push((
            options.workspace.join(".qwen").join("skills"),
            ResourceSource::Project,
        ));
    }
    roots.push((options.user_config_dir.join("skills"), ResourceSource::User));
    if options.load_from_agents_dir
        && let Some(home) = options.effective_home()
    {
        roots.push((
            home.join(".agents").join("skills"),
            ResourceSource::UserCompatibility,
        ));
    }
    for (root, source) in roots {
        scan_skill_root(&root, source, &mut snapshot, &mut seen_canonical);
    }
    snapshot
}

fn scan_skill_root(
    root: &Path,
    source: ResourceSource,
    snapshot: &mut ResourceSnapshot<Skill>,
    seen: &mut HashSet<PathBuf>,
) {
    let entries = match list_dir_sorted(root) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                snapshot.errors.push(LoadError {
                    path: root.display().to_string(),
                    message: error.to_string(),
                });
            }
            return;
        }
    };
    for entry in entries {
        let candidate = if entry.is_dir() {
            entry.join("SKILL.md")
        } else if entry.extension().and_then(|ext| ext.to_str()) == Some("md") {
            entry.clone()
        } else {
            continue;
        };
        let canonical = fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
        if !seen.insert(canonical) {
            continue;
        }
        match load_skill_file(&candidate, source) {
            Ok((skill, diagnostic)) => {
                snapshot.items.push(skill);
                if let Some(message) = diagnostic {
                    snapshot.errors.push(LoadError {
                        path: candidate.display().to_string(),
                        message,
                    });
                }
            }
            Err(error) => snapshot.errors.push(LoadError {
                path: candidate.display().to_string(),
                message: error.to_string(),
            }),
        }
    }
}

fn load_skill_file(
    path: &Path,
    source: ResourceSource,
) -> Result<(Skill, Option<String>), ResourceError> {
    let content = read_limited(path)?;
    let dir_name = path
        .parent()
        .and_then(Path::file_name)
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    match parse_frontmatter(&content) {
        Ok(document) => {
            let name = document
                .frontmatter
                .get("name")
                .filter(|value| !value.is_empty())
                .cloned()
                .unwrap_or_else(|| base_name(path));
            let description = document
                .frontmatter
                .get("description")
                .cloned()
                .unwrap_or_default();
            Ok((
                Skill {
                    name,
                    description,
                    body: document.body,
                    path: path.display().to_string(),
                    source,
                },
                None,
            ))
        }
        Err(error) => {
            let name = if dir_name.is_empty() {
                base_name(path)
            } else {
                dir_name
            };
            Ok((
                Skill {
                    name,
                    description: String::new(),
                    body: content,
                    path: path.display().to_string(),
                    source,
                },
                Some(error),
            ))
        }
    }
}

fn base_name(path: &Path) -> String {
    path.file_stem()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// Loads agent definitions from user and project scopes (user first, project overrides).
pub fn load_agents(options: &ResourceOptions) -> ResourceSnapshot<AgentDefinition> {
    let mut snapshot = ResourceSnapshot::default();
    let mut seen_canonical = HashSet::new();
    let mut roots: Vec<(PathBuf, ResourceSource)> =
        vec![(options.user_config_dir.join("agents"), ResourceSource::User)];
    if options.trusted && !options.is_workspace_home() {
        roots.push((
            options.workspace.join(".qwen").join("agents"),
            ResourceSource::Project,
        ));
    }
    for (root, source) in roots {
        let entries = match list_dir_sorted(&root) {
            Ok(entries) => entries,
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    snapshot.errors.push(LoadError {
                        path: root.display().to_string(),
                        message: error.to_string(),
                    });
                }
                continue;
            }
        };
        for entry in entries {
            if entry.extension().and_then(|ext| ext.to_str()) != Some("md") {
                continue;
            }
            let canonical = fs::canonicalize(&entry).unwrap_or_else(|_| entry.clone());
            if !seen_canonical.insert(canonical) {
                continue;
            }
            match load_agent_file(&entry, source) {
                Ok(agent) => snapshot.items.push(agent),
                Err(error) => snapshot.errors.push(LoadError {
                    path: entry.display().to_string(),
                    message: error.to_string(),
                }),
            }
        }
    }
    snapshot
}

fn load_agent_file(path: &Path, source: ResourceSource) -> Result<AgentDefinition, ResourceError> {
    let content = read_limited(path)?;
    let document = parse_frontmatter(&content).map_err(|reason| ResourceError::Invalid {
        path: path.to_path_buf(),
        reason,
    })?;
    let name = document
        .frontmatter
        .get("name")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| base_name(path));
    let description = document
        .frontmatter
        .get("description")
        .cloned()
        .unwrap_or_default();
    let model = document.frontmatter.get("model").cloned();
    let tools = document
        .frontmatter
        .get("tools")
        .map(|value| {
            value
                .trim_matches(['[', ']'])
                .split(',')
                .map(|item| item.trim().to_string())
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(AgentDefinition {
        name,
        description,
        body: document.body,
        model,
        tools,
        path: path.display().to_string(),
        source,
    })
}

/// Loads output styles from user and project scopes.
pub fn load_output_styles(options: &ResourceOptions) -> ResourceSnapshot<OutputStyle> {
    let mut snapshot = ResourceSnapshot::default();
    let roots = [
        (
            options.user_config_dir.join("output-styles"),
            ResourceSource::User,
        ),
        (
            options.workspace.join(".qwen").join("output-styles"),
            ResourceSource::Project,
        ),
    ];
    for (root, source) in roots {
        let entries = match list_dir_sorted(&root) {
            Ok(entries) => entries,
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    snapshot.errors.push(LoadError {
                        path: root.display().to_string(),
                        message: error.to_string(),
                    });
                }
                continue;
            }
        };
        for entry in entries {
            if entry.extension().and_then(|ext| ext.to_str()) != Some("md") {
                continue;
            }
            match read_limited(&entry).map(|content| match parse_frontmatter(&content) {
                Ok(document) => OutputStyle {
                    name: document
                        .frontmatter
                        .get("name")
                        .filter(|v| !v.is_empty())
                        .cloned()
                        .unwrap_or_else(|| base_name(&entry)),
                    description: document
                        .frontmatter
                        .get("description")
                        .cloned()
                        .unwrap_or_default(),
                    body: document.body,
                    path: entry.display().to_string(),
                    source,
                },
                Err(_) => OutputStyle {
                    name: base_name(&entry),
                    description: String::new(),
                    body: content,
                    path: entry.display().to_string(),
                    source,
                },
            }) {
                Ok(style) => snapshot.items.push(style),
                Err(error) => snapshot.errors.push(LoadError {
                    path: entry.display().to_string(),
                    message: error.to_string(),
                }),
            }
        }
    }
    snapshot
}

/// Reads a bounded context file (e.g. `QWEN.md`) if it exists.
pub fn read_context_file(
    workspace: &Path,
    file_name: &str,
    max_bytes: u64,
) -> Result<Option<String>, ResourceError> {
    let path = workspace.join(file_name);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ResourceError::Io { path, source });
        }
    };
    if metadata.file_type().is_symlink() || metadata.len() > max_bytes {
        return Err(ResourceError::Invalid {
            path,
            reason: "context file is a symlink or exceeds size limit".to_string(),
        });
    }
    fs::read_to_string(&path)
        .map(Some)
        .map_err(|source| ResourceError::Io { path, source })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter() {
        let doc =
            parse_frontmatter("---\nname: demo\ndescription: \"hello\"\n---\n# Body\n").unwrap();
        assert_eq!(
            doc.frontmatter.get("name").map(String::as_str),
            Some("demo")
        );
        assert_eq!(
            doc.frontmatter.get("description").map(String::as_str),
            Some("hello")
        );
        assert_eq!(doc.body, "# Body\n");
    }

    #[test]
    fn trust_gates_project_resources_and_dedupes() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("proj");
        let config = dir.path().join("config");
        fs::create_dir_all(workspace.join(".qwen/skills/proj-skill")).unwrap();
        fs::create_dir_all(config.join("skills/user-skill")).unwrap();
        fs::write(
            workspace.join(".qwen/skills/proj-skill/SKILL.md"),
            "---\nname: proj\ndescription: p\n---\nbody",
        )
        .unwrap();
        fs::write(
            config.join("skills/user-skill/SKILL.md"),
            "---\nname: user\n---\nbody",
        )
        .unwrap();
        let mut options = ResourceOptions::new(config.clone(), workspace.clone(), false);
        options.home_dir = Some(dir.path().join("home"));
        let snapshot = load_skills(&options);
        assert!(snapshot.items.iter().all(|s| s.name != "proj"));
        assert!(snapshot.items.iter().any(|s| s.name == "user"));

        let mut options = ResourceOptions::new(config, workspace, true);
        options.home_dir = Some(dir.path().join("home"));
        let snapshot = load_skills(&options);
        assert!(snapshot.items.iter().any(|s| s.name == "proj"));
    }

    #[test]
    fn skips_symlinked_resource_files() {
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let workspace = dir.path().join("proj");
            let config = dir.path().join("config");
            fs::create_dir_all(config.join("agents")).unwrap();
            let real = dir.path().join("real.md");
            fs::write(&real, "---\nname: real\n---\nbody").unwrap();
            std::os::unix::fs::symlink(&real, config.join("agents/link.md")).unwrap();
            let options = ResourceOptions::new(config, workspace, true);
            let snapshot = load_agents(&options);
            assert_eq!(snapshot.items.len(), 0);
            assert_ne!(snapshot.errors.len(), 0);
        }
    }
}
