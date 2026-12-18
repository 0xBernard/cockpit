//! Permission profiles, action policy evaluation, git/command classifiers, and sandbox checks.
use globset::Glob;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

/// Policy decision for an evaluated action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyAction {
    Allow,
    #[default]
    Ask,
    Deny,
}

impl PolicyAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }

    /// Combines two actions conservatively (`Deny > Ask > Allow`).
    pub fn strictest(self, other: Self) -> Self {
        match (self, other) {
            (Self::Deny, _) | (_, Self::Deny) => Self::Deny,
            (Self::Ask, _) | (_, Self::Ask) => Self::Ask,
            (Self::Allow, Self::Allow) => Self::Allow,
        }
    }
}

/// Named permission profile governing workspace, shell, network, MCP, and git access.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionProfile {
    pub name: String,
    pub description: String,
    pub workspace_read: PolicyAction,
    pub workspace_write: PolicyAction,
    pub workspace_delete_move: PolicyAction,
    pub out_of_workspace: PolicyAction,
    pub shell: PolicyAction,
    pub network: PolicyAction,
    pub external_mcp: PolicyAction,
    pub git_read: PolicyAction,
    pub git_write: PolicyAction,
    #[serde(default)]
    pub allowed_commands: Vec<String>,
    #[serde(default)]
    pub protected_paths: Vec<String>,
    pub strict_enforcement: bool,
}

impl Default for PermissionProfile {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            ..Self::workspace_edit_supervised()
        }
    }
}

impl PermissionProfile {
    /// Read-only inspection of the workspace and git state; all mutations, shell, network, and MCP denied.
    pub fn read_only() -> Self {
        Self {
            name: "read_only".into(),
            description: "Read-only workspace and git inspection; mutations, shell, network, and external MCP denied.".into(),
            workspace_read: PolicyAction::Allow,
            workspace_write: PolicyAction::Deny,
            workspace_delete_move: PolicyAction::Deny,
            out_of_workspace: PolicyAction::Deny,
            shell: PolicyAction::Deny,
            network: PolicyAction::Deny,
            external_mcp: PolicyAction::Deny,
            git_read: PolicyAction::Allow,
            git_write: PolicyAction::Deny,
            allowed_commands: Vec::new(),
            protected_paths: Vec::new(),
            strict_enforcement: true,
        }
    }

    /// Supervised workspace editing: creates/edits allowed, delete/move/shell/network/MCP require approval,
    /// approved verification commands allowed, out-of-workspace/protected paths/git writes denied.
    pub fn workspace_edit_supervised() -> Self {
        Self {
            name: "workspace_edit_supervised".into(),
            description: "Read and edit files inside the workspace; ask for deletes, arbitrary shell, network, and MCP; deny out-of-workspace, protected paths, and git mutations.".into(),
            workspace_read: PolicyAction::Allow,
            workspace_write: PolicyAction::Allow,
            workspace_delete_move: PolicyAction::Ask,
            out_of_workspace: PolicyAction::Deny,
            shell: PolicyAction::Ask,
            network: PolicyAction::Ask,
            external_mcp: PolicyAction::Ask,
            git_read: PolicyAction::Allow,
            git_write: PolicyAction::Deny,
            allowed_commands: vec![
                "cargo test".into(),
                "cargo check".into(),
                "npm test".into(),
                "npm run test".into(),
                "npm run check".into(),
                "pytest".into(),
                "go test".into(),
            ],
            protected_paths: Vec::new(),
            strict_enforcement: true,
        }
    }

    /// Full autonomous access inside the workspace (still protects `.git/**` and out-of-workspace boundary).
    pub fn workspace_full() -> Self {
        Self {
            name: "workspace_full".into(),
            description: "Full file, shell, and git access scoped to the workspace; asks for network and external MCP; protects .git and out-of-workspace.".into(),
            workspace_read: PolicyAction::Allow,
            workspace_write: PolicyAction::Allow,
            workspace_delete_move: PolicyAction::Allow,
            out_of_workspace: PolicyAction::Deny,
            shell: PolicyAction::Allow,
            network: PolicyAction::Ask,
            external_mcp: PolicyAction::Ask,
            git_read: PolicyAction::Allow,
            git_write: PolicyAction::Allow,
            allowed_commands: Vec::new(),
            protected_paths: Vec::new(),
            strict_enforcement: true,
        }
    }

    /// Unrestricted mode for trusted local workflows.
    pub fn yolo() -> Self {
        Self {
            name: "yolo".into(),
            description: "Unrestricted execution without approval prompts or strict sandbox enforcement.".into(),
            workspace_read: PolicyAction::Allow,
            workspace_write: PolicyAction::Allow,
            workspace_delete_move: PolicyAction::Allow,
            out_of_workspace: PolicyAction::Allow,
            shell: PolicyAction::Allow,
            network: PolicyAction::Allow,
            external_mcp: PolicyAction::Allow,
            git_read: PolicyAction::Allow,
            git_write: PolicyAction::Allow,
            allowed_commands: Vec::new(),
            protected_paths: Vec::new(),
            strict_enforcement: false,
        }
    }

    /// Returns the map of all built-in permission profiles keyed by name.
    pub fn builtins() -> BTreeMap<String, PermissionProfile> {
        let mut map = BTreeMap::new();
        for profile in [
            Self::read_only(),
            Self::workspace_edit_supervised(),
            Self::workspace_full(),
            Self::yolo(),
        ] {
            map.insert(profile.name.clone(), profile);
        }
        map
    }

    /// Looks up a built-in profile by name.
    pub fn builtin(name: &str) -> Option<Self> {
        match name.trim() {
            "read_only" => Some(Self::read_only()),
            "workspace_edit_supervised" => Some(Self::workspace_edit_supervised()),
            "workspace_full" => Some(Self::workspace_full()),
            "yolo" => Some(Self::yolo()),
            _ => None,
        }
    }

    /// Returns a copy of this profile with `overrides` applied.
    pub fn with_overrides(&self, overrides: &PermissionOverride) -> Self {
        let mut merged = self.clone();
        if let Some(v) = overrides.workspace_read {
            merged.workspace_read = v;
        }
        if let Some(v) = overrides.workspace_write {
            merged.workspace_write = v;
        }
        if let Some(v) = overrides.workspace_delete_move {
            merged.workspace_delete_move = v;
        }
        if let Some(v) = overrides.out_of_workspace {
            merged.out_of_workspace = v;
        }
        if let Some(v) = overrides.shell {
            merged.shell = v;
        }
        if let Some(v) = overrides.network {
            merged.network = v;
        }
        if let Some(v) = overrides.external_mcp {
            merged.external_mcp = v;
        }
        if let Some(v) = overrides.git_read {
            merged.git_read = v;
        }
        if let Some(v) = overrides.git_write {
            merged.git_write = v;
        }
        for cmd in &overrides.extra_allowed_commands {
            if !merged.allowed_commands.contains(cmd) {
                merged.allowed_commands.push(cmd.clone());
            }
        }
        for path in &overrides.extra_protected_paths {
            if !merged.protected_paths.contains(path) {
                merged.protected_paths.push(path.clone());
            }
        }
        merged
    }
}

/// Session-scoped overrides layered on top of a `PermissionProfile`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_read: Option<PolicyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_write: Option<PolicyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_delete_move: Option<PolicyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_of_workspace: Option<PolicyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<PolicyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<PolicyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_mcp: Option<PolicyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_read: Option<PolicyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_write: Option<PolicyAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_allowed_commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_protected_paths: Vec<String>,
}

/// Action to evaluate against a `PermissionProfile`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActionRequest {
    WorkspaceRead {
        path: PathBuf,
    },
    WorkspaceWrite {
        path: PathBuf,
    },
    WorkspaceDeleteMove {
        paths: Vec<PathBuf>,
    },
    Shell {
        command: String,
        cwd: Option<PathBuf>,
    },
    Network {
        target: String,
    },
    ExternalMcp {
        server: String,
        tool: String,
    },
    Git {
        args: Vec<String>,
        cwd: Option<PathBuf>,
        cockpit_managed: bool,
    },
}

/// Outcome of policy evaluation, including the triggering rule and human-readable reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalOutcome {
    pub decision: PolicyAction,
    pub reason: String,
    pub rule: String,
}

impl EvalOutcome {
    fn new(decision: PolicyAction, rule: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            decision,
            reason: reason.into(),
            rule: rule.into(),
        }
    }
}

/// Evaluates an `ActionRequest` under `profile` and optional `overrides`.
pub fn evaluate(
    profile: &PermissionProfile,
    overrides: Option<&PermissionOverride>,
    workspace_root: Option<&Path>,
    git_common_dir: Option<&Path>,
    action: &ActionRequest,
) -> EvalOutcome {
    let effective = match overrides {
        Some(ovr) => profile.with_overrides(ovr),
        None => profile.clone(),
    };

    match action {
        ActionRequest::WorkspaceRead { path } => evaluate_path_action(
            &effective,
            workspace_root,
            git_common_dir,
            path,
            effective.workspace_read,
            "workspace_read",
            "read",
        ),
        ActionRequest::WorkspaceWrite { path } => evaluate_path_action(
            &effective,
            workspace_root,
            git_common_dir,
            path,
            effective.workspace_write,
            "workspace_write",
            "write",
        ),
        ActionRequest::WorkspaceDeleteMove { paths } => {
            if paths.is_empty() {
                return EvalOutcome::new(
                    effective.workspace_delete_move,
                    "workspace_delete_move",
                    format!(
                        "Profile '{}' sets workspace delete/move to '{}'",
                        effective.name,
                        effective.workspace_delete_move.as_str()
                    ),
                );
            }
            let mut combined: Option<EvalOutcome> = None;
            for path in paths {
                let outcome = evaluate_path_action(
                    &effective,
                    workspace_root,
                    git_common_dir,
                    path,
                    effective.workspace_delete_move,
                    "workspace_delete_move",
                    "delete/move",
                );
                let replace = match &combined {
                    None => true,
                    Some(prev) => outcome.decision > prev.decision,
                };
                if replace {
                    combined = Some(outcome);
                    if combined.as_ref().is_some_and(|o| o.decision == PolicyAction::Deny) {
                        break;
                    }
                }
            }
            combined.unwrap()
        }
        ActionRequest::Shell { command, cwd } => {
            if let Some(dir) = cwd {
                if let Some(blocked) =
                    check_boundary_and_protected(&effective, workspace_root, git_common_dir, dir)
                {
                    return blocked;
                }
            }
            if effective.shell == PolicyAction::Allow {
                return EvalOutcome::new(
                    PolicyAction::Allow,
                    "shell_policy",
                    format!("Profile '{}' allows shell execution", effective.name),
                );
            }
            if is_command_allowed(command, &effective.allowed_commands) {
                return EvalOutcome::new(
                    PolicyAction::Allow,
                    "allowed_command",
                    format!("Command matches trusted allowlist on profile '{}'", effective.name),
                );
            }
            EvalOutcome::new(
                effective.shell,
                "shell_policy",
                format!(
                    "Shell command '{}' is not on the trusted allowlist; profile '{}' sets shell to '{}'",
                    command.trim(),
                    effective.name,
                    effective.shell.as_str()
                ),
            )
        }
        ActionRequest::Network { target } => EvalOutcome::new(
            effective.network,
            "network_policy",
            format!(
                "Profile '{}' sets network access ('{}') to '{}'",
                effective.name,
                target,
                effective.network.as_str()
            ),
        ),
        ActionRequest::ExternalMcp { server, tool } => EvalOutcome::new(
            effective.external_mcp,
            "external_mcp_policy",
            format!(
                "Profile '{}' sets external MCP '{}.{}' to '{}'",
                effective.name,
                server,
                tool,
                effective.external_mcp.as_str()
            ),
        ),
        ActionRequest::Git {
            args,
            cwd,
            cockpit_managed,
        } => {
            if *cockpit_managed {
                return EvalOutcome::new(
                    PolicyAction::Allow,
                    "cockpit_managed_git",
                    "Internal Cockpit-managed git operation is permitted",
                );
            }
            if let Some(dir) = cwd {
                if is_out_of_workspace(dir, workspace_root)
                    && effective.out_of_workspace == PolicyAction::Deny
                {
                    return EvalOutcome::new(
                        PolicyAction::Deny,
                        "out_of_workspace",
                        format!(
                            "Git working directory '{}' is outside workspace root",
                            dir.display()
                        ),
                    );
                }
            }
            match classify_git_command(args) {
                GitActionKind::Read => EvalOutcome::new(
                    effective.git_read,
                    "git_read",
                    format!(
                        "Read-only git operation under profile '{}' is '{}'",
                        effective.name,
                        effective.git_read.as_str()
                    ),
                ),
                GitActionKind::Write => EvalOutcome::new(
                    effective.git_write,
                    "git_write",
                    format!(
                        "Mutating or potentially unsafe git operation under profile '{}' is '{}'",
                        effective.name,
                        effective.git_write.as_str()
                    ),
                ),
            }
        }
    }
}

fn evaluate_path_action(
    profile: &PermissionProfile,
    workspace_root: Option<&Path>,
    git_common_dir: Option<&Path>,
    path: &Path,
    in_workspace_decision: PolicyAction,
    rule_name: &str,
    verb: &str,
) -> EvalOutcome {
    if let Some(blocked) =
        check_boundary_and_protected(profile, workspace_root, git_common_dir, path)
    {
        return blocked;
    }

    EvalOutcome::new(
        in_workspace_decision,
        rule_name,
        format!(
            "Profile '{}' sets workspace {} on '{}' to '{}'",
            profile.name,
            verb,
            path.display(),
            in_workspace_decision.as_str()
        ),
    )
}

fn check_boundary_and_protected(
    profile: &PermissionProfile,
    workspace_root: Option<&Path>,
    git_common_dir: Option<&Path>,
    path: &Path,
) -> Option<EvalOutcome> {
    if is_protected_path(path, workspace_root, git_common_dir, &profile.protected_paths) {
        return Some(EvalOutcome::new(
            PolicyAction::Deny,
            "protected_path",
            format!(
                "Path '{}' matches protected path policy (.git/gitdir or protected_paths)",
                path.display()
            ),
        ));
    }

    if is_out_of_workspace(path, workspace_root) {
        return Some(EvalOutcome::new(
            profile.out_of_workspace,
            "out_of_workspace",
            format!(
                "Path '{}' is outside workspace root and profile '{}' sets out_of_workspace to '{}'",
                path.display(),
                profile.name,
                profile.out_of_workspace.as_str()
            ),
        ));
    }

    None
}

/// Resolves `path` against `workspace_root` (following existing symlinked ancestors when present
/// and normalizing `.` / `..` components lexically).
fn resolve_path(path: &Path, workspace_root: Option<&Path>) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(root) = workspace_root {
        root.join(path)
    } else {
        path.to_path_buf()
    };

    canonicalize_with_tail(&joined)
}

fn resolve_root(root: &Path) -> PathBuf {
    canonicalize_with_tail(root)
}

fn canonicalize_with_tail(path: &Path) -> PathBuf {
    let lexical = lexical_normalize(path);
    // Find deepest existing ancestor to resolve symlinks/junctions (e.g., macOS /var -> /private/var
    // or symlink escapes inside a workspace).
    let mut existing = lexical.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if existing.exists() {
            if let Ok(canon) = std::fs::canonicalize(existing) {
                let mut out = strip_windows_verbatim_prefix(&canon);
                for seg in tail.iter().rev() {
                    out.push(seg);
                }
                return lexical_normalize(&out);
            }
            break;
        }
        match existing.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                match existing.parent() {
                    Some(parent) => existing = parent,
                    None => break,
                }
            }
            None => break,
        }
    }
    lexical
}

fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut normal_depth: usize = 0;
    let mut has_root = false;

    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => {
                has_root = true;
                out.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth > 0 {
                    out.pop();
                    normal_depth -= 1;
                } else if !has_root {
                    out.push("..");
                }
            }
            Component::Normal(seg) => {
                out.push(seg);
                normal_depth += 1;
            }
        }
    }

    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

fn path_starts_with(path: &Path, base: &Path) -> bool {
    let p_comps: Vec<String> = path
        .components()
        .map(normalize_component_for_cmp)
        .collect();
    let b_comps: Vec<String> = base
        .components()
        .map(normalize_component_for_cmp)
        .collect();
    if b_comps.is_empty() || p_comps.len() < b_comps.len() {
        return false;
    }
    p_comps[..b_comps.len()] == b_comps[..]
}

fn normalize_component_for_cmp(comp: Component<'_>) -> String {
    let raw = comp.as_os_str().to_string_lossy();
    #[cfg(windows)]
    {
        raw.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        raw.into_owned()
    }
}

fn normalize_slash(s: &str) -> String {
    let replaced = s.replace('\\', "/");
    let trimmed = replaced.trim_start_matches("./");
    trimmed.to_string()
}

/// Returns `true` when `path` escapes `workspace_root` (including via `..` traversal or symlinks).
pub fn is_out_of_workspace(path: &Path, workspace_root: Option<&Path>) -> bool {
    let Some(root) = workspace_root else {
        return true;
    };
    let resolved_root = resolve_root(root);
    let resolved_path = resolve_path(path, Some(root));
    !path_starts_with(&resolved_path, &resolved_root)
}

/// Returns `true` if `path` touches `.git/**`, `git_common_dir`, or any glob in `protected_paths`.
pub fn is_protected_path(
    path: &Path,
    workspace_root: Option<&Path>,
    git_common_dir: Option<&Path>,
    protected_paths: &[String],
) -> bool {
    let resolved_path = resolve_path(path, workspace_root);

    // 1. Built-in `.git` / `.git/**` component protection.
    for comp in resolved_path.components() {
        if let Component::Normal(seg) = comp {
            if seg.to_string_lossy().eq_ignore_ascii_case(".git") {
                return true;
            }
        }
    }

    // 2. Resolved gitdir / common-dir protection (covers external worktree gitdirs).
    if let Some(common_dir) = git_common_dir {
        let resolved_common = resolve_root(common_dir);
        if path_starts_with(&resolved_path, &resolved_common) {
            return true;
        }
    }

    // 3. Profile and session protected_paths globs.
    let rel_str = if let Some(root) = workspace_root {
        let resolved_root = resolve_root(root);
        resolved_path
            .strip_prefix(&resolved_root)
            .ok()
            .map(|rel| normalize_slash(&rel.to_string_lossy()))
    } else {
        None
    };
    let full_str = normalize_slash(&resolved_path.to_string_lossy());
    let file_name = resolved_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());

    for raw_pattern in protected_paths {
        let pat = normalize_slash(raw_pattern.trim());
        if pat.is_empty() {
            continue;
        }
        let dir_target = pat.strip_suffix("/**");
        if let Ok(glob) = Glob::new(&pat) {
            let matcher = glob.compile_matcher();
            if let Some(ref rel) = rel_str {
                if matcher.is_match(rel.as_str()) {
                    return true;
                }
                if let Some(dir) = dir_target {
                    if rel == dir {
                        return true;
                    }
                }
            }
            if matcher.is_match(full_str.as_str()) {
                return true;
            }
            if !pat.contains('/') {
                if let Some(ref name) = file_name {
                    if matcher.is_match(name.as_str()) {
                        return true;
                    }
                }
            }
        }
    }

    false
}

/// Returns `true` only if `command` contains NO shell metacharacters and its leading tokens match
/// one of `allowed_commands`.
pub fn is_command_allowed(command: &str, allowed_commands: &[String]) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() || allowed_commands.is_empty() {
        return false;
    }
    if contains_shell_metacharacters(trimmed) {
        return false;
    }
    let Some(cmd_tokens) = tokenize_simple_command(trimmed) else {
        return false;
    };
    if cmd_tokens.is_empty() {
        return false;
    }

    for pattern in allowed_commands {
        let p_trimmed = pattern.trim();
        if p_trimmed.is_empty() || contains_shell_metacharacters(p_trimmed) {
            continue;
        }
        if let Some(pat_tokens) = tokenize_simple_command(p_trimmed) {
            if !pat_tokens.is_empty()
                && cmd_tokens.len() >= pat_tokens.len()
                && cmd_tokens[..pat_tokens.len()] == pat_tokens[..]
            {
                return true;
            }
        }
    }
    false
}

fn contains_shell_metacharacters(s: &str) -> bool {
    if s.contains("&&")
        || s.contains("||")
        || s.contains("$(")
        || s.contains("${")
        || s.contains([';', '|', '`', '>', '<', '\n', '\r', '\0', '&'])
    {
        return true;
    }
    false
}

fn tokenize_simple_command(s: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;

    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                has_token = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                has_token = true;
            }
            '\\' if in_double => {
                if let Some(next) = chars.next() {
                    current.push(next);
                } else {
                    return None;
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if has_token {
                    tokens.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            other => {
                current.push(other);
                has_token = true;
            }
        }
    }

    if in_single || in_double {
        return None;
    }
    if has_token {
        tokens.push(current);
    }
    Some(tokens)
}

/// Classification of a git CLI invocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitActionKind {
    Read,
    Write,
}

/// Classifies a git CLI invocation (`args` after `git`) as read-only inspection or mutating/unsafe.
pub fn classify_git_command(args: &[String]) -> GitActionKind {
    if args.is_empty() {
        return GitActionKind::Write;
    }

    let mut idx = 0;
    if args[0] == "git" {
        idx = 1;
    }

    // Parse git global flags before the subcommand.
    while idx < args.len() {
        let arg = args[idx].as_str();
        if !arg.starts_with('-') {
            break;
        }
        // Dangerous global flags (config override / exec-path / external git-dir / work-tree).
        if arg == "-c"
            || arg.starts_with("-c")
            || arg == "--config-env"
            || arg.starts_with("--config-env=")
            || arg == "--exec-path"
            || arg.starts_with("--exec-path=")
            || arg == "--git-dir"
            || arg.starts_with("--git-dir=")
            || arg == "--work-tree"
            || arg.starts_with("--work-tree=")
        {
            return GitActionKind::Write;
        }
        if arg == "-C" {
            // `-C <path>` changes directory; require path arg to exist.
            if idx + 1 >= args.len() {
                return GitActionKind::Write;
            }
            idx += 2;
            continue;
        }
        if matches!(
            arg,
            "--no-pager"
                | "-p"
                | "--paginate"
                | "--bare"
                | "--no-replace-objects"
                | "--literal-pathspecs"
                | "--glob-pathspecs"
                | "--noglob-pathspecs"
                | "--icase-pathspecs"
                | "--no-optional-locks"
                | "--version"
                | "--help"
        ) {
            idx += 1;
            continue;
        }
        return GitActionKind::Write;
    }

    if idx >= args.len() {
        return GitActionKind::Write;
    }

    let subcmd = args[idx].as_str();
    let rest = &args[idx + 1..];

    // Check for `-c` or `--output` style dangerous flags anywhere in subcommand args.
    if rest.iter().any(|a| {
        let s = a.as_str();
        s == "--output" || s.starts_with("--output=") || s == "--ext-diff"
    }) {
        return GitActionKind::Write;
    }

    match subcmd {
        "status" | "diff" | "log" | "show" | "rev-parse" | "ls-files" | "blame" | "merge-base"
        | "cat-file" => GitActionKind::Read,
        "branch" => classify_git_branch(rest),
        "add" | "commit" | "push" | "reset" | "checkout" | "switch" | "clean" | "stash"
        | "rebase" | "merge" | "cherry-pick" | "tag" | "remote" | "config" | "update-ref"
        | "worktree" | "gc" | "am" | "apply" | "restore" | "rm" | "mv" | "pull" | "fetch"
        | "clone" | "init" | "submodule" | "bisect" | "notes" | "reflog" | "filter-branch" => {
            GitActionKind::Write
        }
        _ => GitActionKind::Write,
    }
}

fn classify_git_branch(rest: &[String]) -> GitActionKind {
    let mut saw_list_flag = false;
    for raw in rest {
        let arg = raw.as_str();
        if arg == "--" {
            break;
        }
        if !arg.starts_with('-') {
            // Positional branch arguments create/target branches unless paired with `--list`.
            if !saw_list_flag {
                return GitActionKind::Write;
            }
            continue;
        }
        // Mutating flags on `git branch`.
        if matches!(
            arg,
            "-d" | "-D"
                | "--delete"
                | "-m"
                | "-M"
                | "--move"
                | "-c"
                | "-C"
                | "--copy"
                | "-f"
                | "--force"
                | "-u"
                | "--set-upstream-to"
                | "--unset-upstream"
                | "--edit-description"
                | "-t"
                | "--track"
                | "--no-track"
                | "-l"
                | "--create-reflog"
        ) || arg.starts_with("--set-upstream-to=")
            || arg.starts_with("--delete=")
        {
            return GitActionKind::Write;
        }

        if arg == "--list" {
            saw_list_flag = true;
            continue;
        }
        if matches!(
            arg,
            "--show-current"
                | "-a"
                | "--all"
                | "-r"
                | "--remotes"
                | "-v"
                | "-vv"
                | "--verbose"
                | "--no-color"
                | "--color"
                | "--no-abbrev"
                | "--abbrev"
                | "--merged"
                | "--no-merged"
                | "--contains"
                | "--no-contains"
                | "--points-at"
        ) || arg.starts_with("--color=")
            || arg.starts_with("--abbrev=")
            || arg.starts_with("--sort=")
            || arg.starts_with("--format=")
            || arg.starts_with("--merged=")
            || arg.starts_with("--no-merged=")
            || arg.starts_with("--contains=")
            || arg.starts_with("--no-contains=")
            || arg.starts_with("--points-at=")
        {
            continue;
        }

        return GitActionKind::Write;
    }
    GitActionKind::Read
}

/// Runtime enforcement capabilities advertised by a backend adapter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxCapabilities {
    pub enforces_filesystem_boundary: bool,
    pub enforces_network_isolation: bool,
    pub enforces_git_restrictions: bool,
    pub enforces_shell_allowlist: bool,
    pub enforces_protected_paths: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
}

impl SandboxCapabilities {
    pub fn full() -> Self {
        Self {
            enforces_filesystem_boundary: true,
            enforces_network_isolation: true,
            enforces_git_restrictions: true,
            enforces_shell_allowlist: true,
            enforces_protected_paths: true,
            limitations: Vec::new(),
        }
    }

    pub fn none(limitations: Vec<String>) -> Self {
        Self {
            enforces_filesystem_boundary: false,
            enforces_network_isolation: false,
            enforces_git_restrictions: false,
            enforces_shell_allowlist: false,
            enforces_protected_paths: false,
            limitations,
        }
    }
}

/// Fail-closed verification that `capabilities` can enforce `profile` when `strict_enforcement` is enabled.
pub fn check_enforcement(
    profile: &PermissionProfile,
    capabilities: &SandboxCapabilities,
) -> Result<(), Vec<String>> {
    if !profile.strict_enforcement {
        return Ok(());
    }

    let mut gaps = Vec::new();
    if profile.out_of_workspace != PolicyAction::Allow
        && !capabilities.enforces_filesystem_boundary
    {
        gaps.push(format!(
            "Profile '{}' restricts out-of-workspace access ({}), but backend does not enforce filesystem boundaries",
            profile.name,
            profile.out_of_workspace.as_str()
        ));
    }
    if profile.network == PolicyAction::Deny && !capabilities.enforces_network_isolation {
        gaps.push(format!(
            "Profile '{}' denies network access, but backend does not enforce network isolation",
            profile.name
        ));
    }
    if (profile.git_write == PolicyAction::Deny || profile.git_read == PolicyAction::Deny)
        && !capabilities.enforces_git_restrictions
    {
        gaps.push(format!(
            "Profile '{}' restricts git operations, but backend does not enforce git restrictions",
            profile.name
        ));
    }
    if profile.shell != PolicyAction::Allow && !capabilities.enforces_shell_allowlist {
        gaps.push(format!(
            "Profile '{}' restricts shell commands ({}), but backend does not enforce shell allowlist/approvals",
            profile.name,
            profile.shell.as_str()
        ));
    }
    if !capabilities.enforces_protected_paths {
        gaps.push(format!(
            "Profile '{}' requires protected path enforcement (.git/** and protected_paths), but backend does not enforce protected paths",
            profile.name
        ));
    }

    if gaps.is_empty() {
        Ok(())
    } else {
        Err(gaps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn git_classifier_distinguishes_read_vs_write_and_dangerous_flags() {
        for read_cmd in [
            s(&["status", "--porcelain"]),
            s(&["diff", "--stat"]),
            s(&["log", "-n", "10", "--oneline"]),
            s(&["show", "HEAD:README.md"]),
            s(&["rev-parse", "--show-toplevel"]),
            s(&["ls-files"]),
            s(&["blame", "src/lib.rs"]),
            s(&["merge-base", "main", "HEAD"]),
            s(&["cat-file", "-p", "HEAD"]),
            s(&["branch"]),
            s(&["branch", "--list"]),
            s(&["branch", "--show-current"]),
            s(&["branch", "-a", "-v"]),
            s(&["branch", "-r", "--list", "origin/*"]),
            s(&["-C", "subdir", "status"]),
        ] {
            assert_eq!(
                classify_git_command(&read_cmd),
                GitActionKind::Read,
                "expected read for {read_cmd:?}"
            );
        }

        for write_cmd in [
            s(&["add", "."]),
            s(&["commit", "-m", "msg"]),
            s(&["push", "origin", "main"]),
            s(&["reset", "--hard"]),
            s(&["checkout", "main"]),
            s(&["switch", "-c", "feat"]),
            s(&["clean", "-fd"]),
            s(&["stash"]),
            s(&["branch", "new-branch"]),
            s(&["branch", "-d", "old-branch"]),
            s(&["branch", "-D", "old-branch"]),
            s(&["branch", "-m", "a", "b"]),
            s(&["rebase", "main"]),
            s(&["merge", "feat"]),
            s(&["cherry-pick", "abc123"]),
            s(&["tag", "v1.0"]),
            s(&["remote", "add", "up", "url"]),
            s(&["config", "user.name", "x"]),
            s(&["update-ref", "HEAD", "abc"]),
            s(&["worktree", "add", "../wt"]),
            s(&["gc"]),
            s(&["am", "patch"]),
            s(&["apply", "patch"]),
            s(&["restore", "."]),
            s(&["rm", "file"]),
            s(&["mv", "a", "b"]),
            // Dangerous `-c` config override on a normally read-only subcommand!
            s(&["-c", "core.fsmonitor=evil", "status"]),
            s(&["-ccore.pager=evil", "log"]),
            s(&["diff", "--output=/tmp/leak"]),
            s(&[]),
        ] {
            assert_eq!(
                classify_git_command(&write_cmd),
                GitActionKind::Write,
                "expected write for {write_cmd:?}"
            );
        }
    }

    #[test]
    fn cockpit_managed_git_is_always_allowed() {
        let ro = PermissionProfile::read_only();
        let outcome = evaluate(
            &ro,
            None,
            Some(Path::new("/repo")),
            None,
            &ActionRequest::Git {
                args: s(&["worktree", "add", "/external/wt"]),
                cwd: Some(PathBuf::from("/external")),
                cockpit_managed: true,
            },
        );
        assert_eq!(outcome.decision, PolicyAction::Allow);
        assert_eq!(outcome.rule, "cockpit_managed_git");
    }

    #[test]
    fn command_allowlist_rejects_shell_metacharacters() {
        let profile = PermissionProfile::workspace_edit_supervised();
        let root = Path::new("/workspace");

        let ok = evaluate(
            &profile,
            None,
            Some(root),
            None,
            &ActionRequest::Shell {
                command: "cargo test -p cockpit-core".into(),
                cwd: None,
            },
        );
        assert_eq!(ok.decision, PolicyAction::Allow);
        assert_eq!(ok.rule, "allowed_command");

        for sneaky in [
            "cargo test && rm -rf /",
            "cargo test || curl evil.com",
            "cargo test; rm -rf /",
            "cargo test | cat",
            "cargo test `whoami`",
            "cargo test $(id)",
            "cargo test > /tmp/pwn",
            "cargo test < /etc/passwd",
            "cargo test\nrm -rf /",
            "cargo test\rrm -rf /",
            "cargo test & rm -rf /",
            "cargo test_other",
            "bash -c 'cargo test'",
        ] {
            let res = evaluate(
                &profile,
                None,
                Some(root),
                None,
                &ActionRequest::Shell {
                    command: sneaky.into(),
                    cwd: None,
                },
            );
            assert_eq!(
                res.decision,
                PolicyAction::Ask,
                "metacharacter/unlisted command must NOT be auto-allowed: {sneaky}"
            );
            assert_eq!(res.rule, "shell_policy");
        }
    }

    struct TestTempDir(PathBuf);
    impl TestTempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "cockpit-perm-test-{}",
                uuid::Uuid::now_v7()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn protected_paths_and_out_of_workspace_traversal_detection() {
        let temp = TestTempDir::new();
        let ws = temp.path().join("workspace");
        let outside = temp.path().join("outside");
        let common_git = temp.path().join("main-repo").join(".git");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&common_git).unwrap();

        let mut profile = PermissionProfile::workspace_edit_supervised();
        profile.protected_paths = s(&[".env*", "secrets/**", "*.pem"]);

        // Built-in .git/** protection
        let git_write = evaluate(
            &profile,
            None,
            Some(&ws),
            Some(&common_git),
            &ActionRequest::WorkspaceWrite {
                path: PathBuf::from(".git/hooks/pre-commit"),
            },
        );
        assert_eq!(git_write.decision, PolicyAction::Deny);
        assert_eq!(git_write.rule, "protected_path");

        // Resolved external git_common_dir protection
        let common_write = evaluate(
            &profile,
            None,
            Some(&ws),
            Some(&common_git),
            &ActionRequest::WorkspaceWrite {
                path: common_git.join("config"),
            },
        );
        assert_eq!(common_write.decision, PolicyAction::Deny);
        assert_eq!(common_write.rule, "protected_path");

        // Glob protected_paths matching (Windows/POSIX normalization)
        for p in [".env", ".env.local", r"secrets\api\token.txt", "certs/prod.pem"] {
            let res = evaluate(
                &profile,
                None,
                Some(&ws),
                None,
                &ActionRequest::WorkspaceRead {
                    path: PathBuf::from(p),
                },
            );
            assert_eq!(res.decision, PolicyAction::Deny, "expected deny for {p}");
            assert_eq!(res.rule, "protected_path");
        }

        // Lexical `..` traversal escaping workspace
        let escape = evaluate(
            &profile,
            None,
            Some(&ws),
            None,
            &ActionRequest::WorkspaceWrite {
                path: PathBuf::from("src/../../outside/evil.txt"),
            },
        );
        assert_eq!(escape.decision, PolicyAction::Deny);
        assert_eq!(escape.rule, "out_of_workspace");

        // Safe `..` remaining inside workspace
        let inside = evaluate(
            &profile,
            None,
            Some(&ws),
            None,
            &ActionRequest::WorkspaceWrite {
                path: PathBuf::from("src/../README.md"),
            },
        );
        assert_eq!(inside.decision, PolicyAction::Allow);
        assert_eq!(inside.rule, "workspace_write");
    }

    #[test]
    fn session_overrides_layer_on_profile() {
        let base = PermissionProfile::workspace_edit_supervised();
        let ovr = PermissionOverride {
            workspace_delete_move: Some(PolicyAction::Allow),
            network: Some(PolicyAction::Deny),
            extra_allowed_commands: s(&["just test"]),
            extra_protected_paths: s(&["Cargo.lock"]),
            ..Default::default()
        };
        let ws = Path::new("/repo");

        let del = evaluate(
            &base,
            Some(&ovr),
            Some(ws),
            None,
            &ActionRequest::WorkspaceDeleteMove {
                paths: vec![PathBuf::from("tmp.txt")],
            },
        );
        assert_eq!(del.decision, PolicyAction::Allow);

        let net = evaluate(
            &base,
            Some(&ovr),
            Some(ws),
            None,
            &ActionRequest::Network {
                target: "https://example.com".into(),
            },
        );
        assert_eq!(net.decision, PolicyAction::Deny);

        let cmd = evaluate(
            &base,
            Some(&ovr),
            Some(ws),
            None,
            &ActionRequest::Shell {
                command: "just test".into(),
                cwd: None,
            },
        );
        assert_eq!(cmd.decision, PolicyAction::Allow);

        let lock = evaluate(
            &base,
            Some(&ovr),
            Some(ws),
            None,
            &ActionRequest::WorkspaceWrite {
                path: PathBuf::from("Cargo.lock"),
            },
        );
        assert_eq!(lock.decision, PolicyAction::Deny);
        assert_eq!(lock.rule, "protected_path");
    }

    #[test]
    fn check_enforcement_fails_closed_when_strict_and_gaps_exist() {
        let supervised = PermissionProfile::workspace_edit_supervised();
        assert!(check_enforcement(&supervised, &SandboxCapabilities::full()).is_ok());

        let weak = SandboxCapabilities {
            enforces_filesystem_boundary: true,
            enforces_network_isolation: false,
            enforces_git_restrictions: false,
            enforces_shell_allowlist: false,
            enforces_protected_paths: true,
            limitations: s(&["no network isolation"]),
        };
        let errs = check_enforcement(&supervised, &weak).unwrap_err();
        assert_eq!(errs.len(), 2); // git_restrictions + shell_allowlist (network is Ask, not Deny)

        let ro = PermissionProfile::read_only();
        let ro_errs = check_enforcement(&ro, &weak).unwrap_err();
        assert_eq!(ro_errs.len(), 3); // network_isolation + git_restrictions + shell_allowlist

        let yolo = PermissionProfile::yolo();
        assert!(check_enforcement(&yolo, &SandboxCapabilities::none(vec![])).is_ok());
    }
}
