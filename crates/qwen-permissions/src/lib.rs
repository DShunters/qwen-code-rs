//! Permission evaluation, path confinement, and audit logging.
//!
//! Decisions are made in trusted code outside the model loop; model output can
//! only request an action and can never grant permission.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
pub use qwen_types::PermissionMode;
use serde::{Deserialize, Serialize};

/// Tool risk class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Reads data without side effects.
    ReadOnly,
    /// Mutates files or external state.
    Mutating,
    /// Executes processes or arbitrary code.
    Execute,
}

/// A permission decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PermissionDecision {
    /// Action is allowed.
    Allow,
    /// Action is denied with a reason.
    Deny {
        /// Human-readable reason.
        reason: String,
    },
}

impl PermissionDecision {
    /// Returns true when allowed.
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }

    /// Creates a denial.
    pub fn deny(reason: impl Into<String>) -> Self {
        Self::Deny {
            reason: reason.into(),
        }
    }
}

/// Description of an action requiring authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRequest {
    /// Tool name.
    pub tool: String,
    /// Risk class.
    pub risk: Risk,
    /// Short human-readable description.
    pub action: String,
    /// Target path, if the action touches a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<PathBuf>,
}

/// Async approval callback used when a request needs user consent.
#[async_trait]
pub trait ApprovalHandler: Send + Sync {
    /// Asks for approval. Implementations must fail closed on error.
    async fn approve(&self, request: &PermissionRequest) -> PermissionDecision;
}

/// Approver that allows everything (used in tests or bypass mode).
#[derive(Debug, Default)]
pub struct AllowAllApprover;

#[async_trait]
impl ApprovalHandler for AllowAllApprover {
    async fn approve(&self, _request: &PermissionRequest) -> PermissionDecision {
        PermissionDecision::Allow
    }
}

/// Approver that denies everything (headless default).
#[derive(Debug, Default)]
pub struct DenyAllApprover;

#[async_trait]
impl ApprovalHandler for DenyAllApprover {
    async fn approve(&self, request: &PermissionRequest) -> PermissionDecision {
        PermissionDecision::deny(format!(
            "approval required for tool '{}' but no interactive approver is available",
            request.tool
        ))
    }
}

/// Static permission policy.
#[derive(Debug, Clone, Default)]
pub struct PermissionConfig {
    /// Additional allowed directories.
    pub additional_directories: Vec<PathBuf>,
    /// Optional allowlist of tool names.
    pub tool_allowlist: Option<HashSet<String>>,
    /// Denied tool names.
    pub tool_exclude: HashSet<String>,
    /// Disable bypass-permissions mode.
    pub disable_yolo_mode: bool,
    /// Optional path for the JSONL audit log.
    pub audit_log: Option<PathBuf>,
}

/// Permission errors.
#[derive(Debug, thiserror::Error)]
pub enum PermissionError {
    /// Invalid mode/configuration.
    #[error("permission configuration error: {0}")]
    Config(String),
    /// Path is outside allowed roots or symlink escape.
    #[error("path denied: {0}")]
    PathDenied(String),
    /// Filesystem error while resolving a path.
    #[error("path I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Permission manager holding workspace confinement and current mode.
#[derive(Debug, Clone)]
pub struct PermissionManager {
    workspace_root: PathBuf,
    allowed_roots: Vec<PathBuf>,
    mode: Arc<parking_lot::RwLock<PermissionMode>>,
    disable_yolo_mode: bool,
    tool_allowlist: Option<HashSet<String>>,
    tool_exclude: HashSet<String>,
    audit_log: Option<PathBuf>,
}

impl PermissionManager {
    /// Creates a manager after validating mode constraints.
    pub fn new(
        workspace_root: &Path,
        mode: PermissionMode,
        config: PermissionConfig,
    ) -> Result<Self, PermissionError> {
        if mode == PermissionMode::BypassPermissions && config.disable_yolo_mode {
            return Err(PermissionError::Config(
                "bypass_permissions mode is disabled by security.disableYoloMode".to_string(),
            ));
        }
        let workspace_root = resolve_root(workspace_root)?;
        let mut allowed_roots = vec![workspace_root.clone()];
        for directory in config.additional_directories {
            allowed_roots.push(resolve_root(&directory)?);
        }
        allowed_roots.sort();
        allowed_roots.dedup();
        Ok(Self {
            workspace_root,
            allowed_roots,
            mode: Arc::new(parking_lot::RwLock::new(mode)),
            disable_yolo_mode: config.disable_yolo_mode,
            tool_allowlist: config.tool_allowlist,
            tool_exclude: config.tool_exclude,
            audit_log: config.audit_log,
        })
    }

    /// Current permission mode.
    pub fn mode(&self) -> PermissionMode {
        *self.mode.read()
    }

    /// Changes the active permission mode at runtime.
    ///
    /// Bypass mode remains rejected when `security.disableYoloMode` is set.
    pub fn set_mode(&self, mode: PermissionMode) -> Result<(), PermissionError> {
        if mode == PermissionMode::BypassPermissions && self.disable_yolo_mode {
            return Err(PermissionError::Config(
                "bypass_permissions mode is disabled by security.disableYoloMode".to_string(),
            ));
        }
        *self.mode.write() = mode;
        Ok(())
    }

    /// Workspace root (canonicalized).
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Returns true if a tool is available under settings allow/deny lists.
    pub fn is_tool_allowed(&self, tool: &str) -> bool {
        if self.tool_exclude.contains(tool) {
            return false;
        }
        self.tool_allowlist
            .as_ref()
            .is_none_or(|allowlist| allowlist.contains(tool))
    }

    /// Resolves a path and enforces confinement to workspace/additional roots.
    ///
    /// For new files (`must_exist == false`), the nearest existing ancestor is
    /// canonicalized so symlink traversal outside the workspace is rejected.
    pub fn resolve_path(&self, raw: &Path, must_exist: bool) -> Result<PathBuf, PermissionError> {
        let raw_str = raw.to_string_lossy();
        if raw_str.contains('\0') {
            return Err(PermissionError::PathDenied("path contains NUL".to_string()));
        }
        let expanded = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.workspace_root.join(raw)
        };
        if expanded
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            // Allow `..` only if the canonical result still stays in root.
            let normalized = normalize_lexically(&expanded);
            return self.resolve_existing_or_parent(&normalized, must_exist);
        }
        self.resolve_existing_or_parent(&expanded, must_exist)
    }

    fn resolve_existing_or_parent(
        &self,
        path: &Path,
        must_exist: bool,
    ) -> Result<PathBuf, PermissionError> {
        if path.exists() {
            let canonical = fs::canonicalize(path)?;
            if !self.is_within_allowed(&canonical) {
                return Err(PermissionError::PathDenied(format!(
                    "{} is outside the workspace and additional directories",
                    canonical.display()
                )));
            }
            if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
                // Reading/writing through a symlink is allowed only if the
                // canonical target stays inside allowed roots (checked above).
            }
            return Ok(canonical);
        }
        if must_exist {
            return Err(PermissionError::PathDenied(format!(
                "path does not exist: {}",
                path.display()
            )));
        }
        let mut ancestor = path.parent().map(Path::to_path_buf);
        let mut suffix: Vec<PathBuf> = path.file_name().map(PathBuf::from).into_iter().collect();
        while let Some(current) = ancestor {
            if current.exists() {
                let canonical = fs::canonicalize(&current)?;
                if !self.is_within_allowed(&canonical) {
                    return Err(PermissionError::PathDenied(format!(
                        "parent {} is outside the workspace and additional directories",
                        canonical.display()
                    )));
                }
                let mut resolved = canonical;
                for component in suffix.iter().rev() {
                    resolved.push(component);
                }
                if !self.is_within_allowed(&resolved) {
                    return Err(PermissionError::PathDenied(format!(
                        "{} is outside the workspace and additional directories",
                        resolved.display()
                    )));
                }
                return Ok(resolved);
            }
            if let Some(name) = current.file_name() {
                suffix.push(PathBuf::from(name));
            }
            ancestor = current.parent().map(Path::to_path_buf);
        }
        Err(PermissionError::PathDenied(format!(
            "cannot resolve path: {}",
            path.display()
        )))
    }

    fn is_within_allowed(&self, canonical: &Path) -> bool {
        self.allowed_roots
            .iter()
            .any(|root| canonical.starts_with(root))
    }

    /// Evaluates a request, optionally calling the approval handler.
    pub async fn authorize(
        &self,
        request: &PermissionRequest,
        approver: &dyn ApprovalHandler,
    ) -> PermissionDecision {
        let decision = self.evaluate(request, approver).await;
        self.audit(request, &decision);
        decision
    }

    async fn evaluate(
        &self,
        request: &PermissionRequest,
        approver: &dyn ApprovalHandler,
    ) -> PermissionDecision {
        if !self.is_tool_allowed(&request.tool) {
            return PermissionDecision::deny(format!(
                "tool '{}' is not allowed by settings",
                request.tool
            ));
        }
        if let Some(target) = &request.target {
            let check = self.resolve_path(target, request.risk == Risk::ReadOnly);
            if let Err(error) = check {
                return PermissionDecision::deny(error.to_string());
            }
        }
        let mode = self.mode();
        match mode {
            PermissionMode::BypassPermissions => PermissionDecision::Allow,
            PermissionMode::Plan => match request.risk {
                Risk::ReadOnly => PermissionDecision::Allow,
                Risk::Mutating | Risk::Execute => {
                    PermissionDecision::deny("plan mode is read-only")
                }
            },
            PermissionMode::DontAsk => match request.risk {
                Risk::ReadOnly => PermissionDecision::Allow,
                Risk::Mutating | Risk::Execute => {
                    PermissionDecision::deny("approval required but permission mode is dont_ask")
                }
            },
            PermissionMode::Default => match request.risk {
                Risk::ReadOnly => PermissionDecision::Allow,
                Risk::Mutating | Risk::Execute => approver.approve(request).await,
            },
            PermissionMode::AcceptEdits => match request.risk {
                Risk::ReadOnly | Risk::Mutating => PermissionDecision::Allow,
                Risk::Execute => approver.approve(request).await,
            },
            PermissionMode::Auto => match request.risk {
                Risk::ReadOnly | Risk::Mutating => PermissionDecision::Allow,
                Risk::Execute => approver.approve(request).await,
            },
        }
    }

    fn audit(&self, request: &PermissionRequest, decision: &PermissionDecision) {
        let Some(path) = &self.audit_log else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        if qwen_types::paths::ensure_private_dir(parent).is_err() {
            return;
        }
        let record = serde_json::json!({
            "timestamp": qwen_types::timestamp::now_rfc3339(),
            "mode": self.mode().as_str(),
            "tool": request.tool,
            "risk": request.risk,
            "action": request.action,
            "target": request.target.as_ref().map(|p| p.display().to_string()),
            "decision": decision,
        });
        let Ok(mut line) = serde_json::to_string(&record) else {
            return;
        };
        line.push('\n');
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        if let Ok(mut file) = options.open(path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

fn resolve_root(root: &Path) -> Result<PathBuf, PermissionError> {
    fs::canonicalize(root).map_err(PermissionError::Io)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager(mode: PermissionMode) -> (tempfile::TempDir, PermissionManager) {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("a.txt"), "hello").unwrap();
        let mgr = PermissionManager::new(
            &workspace,
            mode,
            PermissionConfig {
                audit_log: Some(dir.path().join("audit.jsonl")),
                ..PermissionConfig::default()
            },
        )
        .unwrap();
        (dir, mgr)
    }

    #[test]
    fn plan_mode_denies_mutations() {
        let (_dir, mgr) = manager(PermissionMode::Plan);
        let request = PermissionRequest {
            tool: "write_file".to_string(),
            risk: Risk::Mutating,
            action: "write".to_string(),
            target: Some(mgr.workspace_root().join("new.txt")),
        };
        let decision = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(mgr.authorize(&request, &AllowAllApprover));
        assert!(!decision.is_allowed());
    }

    #[test]
    fn blocks_traversal_and_symlink_escape() {
        let (dir, mgr) = manager(PermissionMode::Auto);
        assert!(
            mgr.resolve_path(Path::new("../outside.txt"), false)
                .is_err()
        );
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.txt");
            fs::write(&outside, "secret").unwrap();
            let link = mgr.workspace_root().join("link.txt");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(mgr.resolve_path(Path::new("link.txt"), true).is_err());
        }
    }

    #[test]
    fn yolo_can_be_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();
        let result = PermissionManager::new(
            &workspace,
            PermissionMode::BypassPermissions,
            PermissionConfig {
                disable_yolo_mode: true,
                ..PermissionConfig::default()
            },
        );
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn default_mode_asks_for_execute_and_audits() {
        let (dir, mgr) = manager(PermissionMode::Default);
        let request = PermissionRequest {
            tool: "bash".to_string(),
            risk: Risk::Execute,
            action: "ls".to_string(),
            target: None,
        };
        let decision = mgr.authorize(&request, &DenyAllApprover).await;
        assert!(!decision.is_allowed());
        let audit = fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        assert!(audit.contains("\"tool\":\"bash\""));
    }
}
