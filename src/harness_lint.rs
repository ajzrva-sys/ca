use crate::config::CaConfig;
use crate::runtime::{ActiveProfile, RuntimePaths};
use crate::skills::{self, MAX_SKILL_BYTES, MAX_SKILL_DESCRIPTION_CHARS};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Take};
use std::path::{Path, PathBuf};

pub const MAX_INJECTED_AGENTS_MD_BYTES: usize = 64 * 1024;
const MAX_LINT_FILES: usize = 256;
const MAX_LINT_DEPTH: usize = 8;
const MAX_LINT_FILE_BYTES: usize = 256 * 1024;
const SKIP_DIR_NAMES: &[&str] = &[
    ".git",
    "target",
    "oracles",
    "reference",
    "ca-hrs-252",
    "node_modules",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintFinding {
    pub error: bool,
    pub rule_id: &'static str,
    pub path: String,
    pub evidence: String,
    pub remediation: &'static str,
}

pub struct LintRequest<'a> {
    pub workspace: &'a Path,
    pub cwd: &'a Path,
    pub runtime_paths: &'a RuntimePaths,
    pub profile: &'a ActiveProfile,
    pub config: &'a CaConfig,
}

pub fn lint(request: LintRequest<'_>) -> Vec<LintFinding> {
    let mut linter = Linter {
        workspace: request.workspace.to_path_buf(),
        findings: Vec::new(),
        files_seen: 0,
    };
    linter.lint_instructions(request.cwd, request.runtime_paths, request.profile);
    linter.lint_skills(
        request.cwd,
        request.runtime_paths,
        request.profile,
        request.config,
    );
    linter.findings.sort_by(|left, right| {
        right
            .error
            .cmp(&left.error)
            .then_with(|| left.rule_id.cmp(right.rule_id))
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.evidence.cmp(&right.evidence))
    });
    linter.findings
}

struct Linter {
    workspace: PathBuf,
    findings: Vec<LintFinding>,
    files_seen: usize,
}

struct InstructionFile {
    path: PathBuf,
    text: String,
}

impl Linter {
    fn lint_instructions(
        &mut self,
        cwd: &Path,
        runtime_paths: &RuntimePaths,
        profile: &ActiveProfile,
    ) {
        let mut files = Vec::new();
        if !matches!(profile, ActiveProfile::Bare) {
            for path in runtime_paths.global_instruction_files() {
                if let Some(file) = self.read_instruction(&path) {
                    files.push(file);
                }
            }
        }
        for path in self.discover_agents_md() {
            if let Some(file) = self.read_instruction(&path) {
                files.push(file);
            }
        }
        let _ = cwd;
        for file in &files {
            self.check_instruction_size(file);
            self.check_instruction_links(file);
            self.check_instruction_references(file);
        }
        self.check_nested_contradictions(&files);
    }

    fn discover_agents_md(&mut self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut pending = vec![(self.workspace.clone(), 0usize)];
        while let Some((directory, depth)) = pending.pop() {
            if self.files_seen >= MAX_LINT_FILES {
                break;
            }
            let entries = match fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            let mut entries = entries.filter_map(Result::ok).collect::<Vec<_>>();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                let metadata = match fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(_) => continue,
                };
                if metadata.file_type().is_symlink() {
                    continue;
                }
                if metadata.is_dir() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if depth < MAX_LINT_DEPTH
                        && !SKIP_DIR_NAMES.contains(&name.as_ref())
                        && !name.starts_with('.')
                    {
                        pending.push((path, depth.saturating_add(1)));
                    }
                    continue;
                }
                if metadata.is_file() && entry.file_name() == "AGENTS.md" {
                    found.push(path);
                }
            }
        }
        found.sort();
        found
    }

    fn read_instruction(&mut self, path: &Path) -> Option<InstructionFile> {
        let metadata = fs::symlink_metadata(path).ok()?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return None;
        }
        self.files_seen = self.files_seen.saturating_add(1);
        if metadata.len() as usize > MAX_INJECTED_AGENTS_MD_BYTES {
            self.add(
                true,
                "LINT-AGENTS-SIZE",
                path,
                format!(
                    "AGENTS.md is {} bytes; ca bounds injected instruction files at {} bytes",
                    metadata.len(),
                    MAX_INJECTED_AGENTS_MD_BYTES
                ),
                "Shorten the instruction file to the 64 KiB harness-file budget.",
            );
        }
        let bytes = read_bounded_nofollow(path, MAX_LINT_FILE_BYTES).ok()?;
        let text = String::from_utf8(bytes).ok()?;
        Some(InstructionFile {
            path: path.to_path_buf(),
            text,
        })
    }

    fn check_instruction_size(&mut self, file: &InstructionFile) {
        if file.text.len() > MAX_INJECTED_AGENTS_MD_BYTES
            && !self.findings.iter().any(|finding| {
                finding.rule_id == "LINT-AGENTS-SIZE" && finding.path == self.label(&file.path)
            })
        {
            self.add(
                true,
                "LINT-AGENTS-SIZE",
                &file.path,
                format!(
                    "AGENTS.md is {} bytes; ca bounds injected instruction files at {} bytes",
                    file.text.len(),
                    MAX_INJECTED_AGENTS_MD_BYTES
                ),
                "Shorten the instruction file to the 64 KiB harness-file budget.",
            );
        }
    }

    fn check_instruction_links(&mut self, file: &InstructionFile) {
        let visible = strip_fenced_code(&file.text);
        for destination in markdown_destinations(&visible) {
            if skip_destination(&destination) {
                continue;
            }
            let resolved = resolve_reference(&file.path, &self.workspace, &destination);
            if !path_exists_nofollow(&resolved) {
                self.add(
                    true,
                    "LINT-AGENTS-LINK",
                    &file.path,
                    format!("relative link does not resolve: {destination}"),
                    "Fix or remove the broken relative link.",
                );
            }
        }
    }

    fn check_instruction_references(&mut self, file: &InstructionFile) {
        let visible = strip_fenced_code(&file.text);
        for token in backtick_tokens(&visible) {
            if looks_like_file_ref(&token) {
                let resolved = resolve_reference(&file.path, &self.workspace, &token);
                if !path_exists_nofollow(&resolved) {
                    self.add(
                        false,
                        "LINT-AGENTS-FILE",
                        &file.path,
                        format!("referenced path does not exist: {token}"),
                        "Create the referenced file or remove the stale path.",
                    );
                }
            } else if let Some(command) = command_reference(&token) {
                if !command_exists(&command, &self.workspace, file.path.parent()) {
                    self.add(
                        false,
                        "LINT-AGENTS-CMD",
                        &file.path,
                        format!("referenced command is not resolvable: {command}"),
                        "Install the command or correct the instruction text.",
                    );
                }
                if let Some(script) = command_script_argument(&token) {
                    let resolved = resolve_reference(&file.path, &self.workspace, &script);
                    if !path_exists_nofollow(&resolved) {
                        self.add(
                            false,
                            "LINT-AGENTS-FILE",
                            &file.path,
                            format!("referenced path does not exist: {script}"),
                            "Create the referenced file or remove the stale path.",
                        );
                    }
                }
            }
        }
    }

    fn check_nested_contradictions(&mut self, files: &[InstructionFile]) {
        let mut rules = Vec::new();
        for file in files {
            if file.path.file_name().and_then(|name| name.to_str()) != Some("AGENTS.md") {
                continue;
            }
            if !file.path.starts_with(&self.workspace) {
                continue;
            }
            rules.push((file.path.clone(), extract_polarity_rules(&file.text)));
        }
        for (nested_path, nested_rules) in &rules {
            for (parent_path, parent_rules) in &rules {
                if nested_path == parent_path {
                    continue;
                }
                let Some(nested_dir) = nested_path.parent() else {
                    continue;
                };
                let Some(parent_dir) = parent_path.parent() else {
                    continue;
                };
                if nested_dir == parent_dir || !nested_dir.starts_with(parent_dir) {
                    continue;
                }
                for nested in nested_rules {
                    for parent in parent_rules {
                        if nested.object == parent.object && nested.forbid != parent.forbid {
                            self.add(
                                false,
                                "LINT-AGENTS-CONFLICT",
                                nested_path,
                                format!(
                                    "nested rule conflicts with {}: {}",
                                    self.label(parent_path),
                                    nested.object
                                ),
                                "Align the nested instruction with the parent AGENTS.md rule.",
                            );
                        }
                    }
                }
            }
        }
    }

    fn lint_skills(
        &mut self,
        cwd: &Path,
        runtime_paths: &RuntimePaths,
        profile: &ActiveProfile,
        config: &CaConfig,
    ) {
        let mut names: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for root in skill_roots(&self.workspace, cwd, runtime_paths, profile, config) {
            for skill_md in discover_skill_files(&root) {
                if let Some(name) = self.lint_one_skill(&skill_md) {
                    names.entry(name).or_default().push(skill_md);
                }
            }
        }
        for (name, paths) in names {
            if paths.len() < 2 {
                continue;
            }
            for path in paths {
                self.add(
                    true,
                    "LINT-SKILL-DUP",
                    &path,
                    format!("duplicate skill name: {name}"),
                    "Rename one skill so catalog names stay unique.",
                );
            }
        }
    }

    fn lint_one_skill(&mut self, skill_md: &Path) -> Option<String> {
        let metadata = fs::symlink_metadata(skill_md).ok()?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return None;
        }
        self.files_seen = self.files_seen.saturating_add(1);
        if metadata.len() > MAX_SKILL_BYTES {
            self.add(
                true,
                "LINT-SKILL-SIZE",
                skill_md,
                format!(
                    "SKILL.md is {} bytes; ca loads at most {} bytes",
                    metadata.len(),
                    MAX_SKILL_BYTES
                ),
                "Shorten the skill body to the loader byte limit.",
            );
        }
        let bytes = read_bounded_nofollow(skill_md, MAX_SKILL_BYTES as usize + 1).ok()?;
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                self.add(
                    true,
                    "LINT-SKILL-FRONTMATTER",
                    skill_md,
                    "SKILL.md is not valid UTF-8".into(),
                    "Rewrite the skill as UTF-8 with name and description frontmatter.",
                );
                return None;
            }
        };
        let extracted = extract_frontmatter_fields(&text);
        if extracted.missing_delimiters {
            self.add(
                true,
                "LINT-SKILL-FRONTMATTER",
                skill_md,
                "SKILL.md is missing YAML frontmatter delimiters".into(),
                "Add opening and closing --- frontmatter with name and description.",
            );
            return None;
        }
        if extracted.name.as_deref().unwrap_or("").is_empty() {
            self.add(
                true,
                "LINT-SKILL-FRONTMATTER",
                skill_md,
                "SKILL.md frontmatter is missing name".into(),
                "Add a name field that matches the skill directory.",
            );
        }
        if extracted.description.as_deref().unwrap_or("").is_empty() {
            self.add(
                true,
                "LINT-SKILL-FRONTMATTER",
                skill_md,
                "SKILL.md frontmatter is missing description".into(),
                "Add a description of at most 1024 characters.",
            );
        }
        if extracted
            .description
            .as_ref()
            .is_some_and(|description| description.chars().count() > MAX_SKILL_DESCRIPTION_CHARS)
        {
            self.add(
                true,
                "LINT-SKILL-DESC",
                skill_md,
                format!(
                    "description is {} characters; the catalog limit is {}",
                    extracted
                        .description
                        .as_ref()
                        .map(|description| description.chars().count())
                        .unwrap_or(0),
                    MAX_SKILL_DESCRIPTION_CHARS
                ),
                "Shorten the description to the catalog character limit.",
            );
        }
        match skills::parse_skill_document(&text) {
            Ok(parsed) => {
                if parsed.body.len() as u64 > MAX_SKILL_BYTES {
                    self.add(
                        true,
                        "LINT-SKILL-SIZE",
                        skill_md,
                        format!(
                            "skill body is {} bytes; ca loads at most {} bytes",
                            parsed.body.len(),
                            MAX_SKILL_BYTES
                        ),
                        "Shorten the skill body to the loader byte limit.",
                    );
                }
                if let Some(directory) = skill_md
                    .parent()
                    .and_then(|parent| parent.file_name())
                    .and_then(|name| name.to_str())
                {
                    if directory != parsed.name {
                        self.add(
                            true,
                            "LINT-SKILL-FRONTMATTER",
                            skill_md,
                            format!(
                                "skill name {} does not match directory {directory}",
                                parsed.name
                            ),
                            "Rename the skill or its directory so they match.",
                        );
                    }
                }
                self.check_skill_helpers(skill_md, &text);
                Some(parsed.name)
            }
            Err(error) => {
                if extracted.name.is_some() && extracted.description.is_some() {
                    self.add(
                        true,
                        "LINT-SKILL-FRONTMATTER",
                        skill_md,
                        error,
                        "Repair the SKILL.md frontmatter so ca can load the skill.",
                    );
                }
                self.check_skill_helpers(skill_md, &text);
                extracted.name
            }
        }
    }

    fn check_skill_helpers(&mut self, skill_md: &Path, text: &str) {
        let Some(root) = skill_md.parent() else {
            return;
        };
        let visible = strip_fenced_code(text);
        let mut helpers = BTreeSet::new();
        for destination in markdown_destinations(&visible) {
            if looks_like_skill_helper(&destination) {
                helpers.insert(destination);
            }
        }
        for token in backtick_tokens(&visible) {
            if looks_like_skill_helper(&token) {
                helpers.insert(token);
            }
        }
        for helper in helpers {
            let path = root.join(&helper);
            if !path_exists_nofollow(&path) {
                self.add(
                    true,
                    "LINT-SKILL-HELPER",
                    skill_md,
                    format!("referenced helper is missing: {helper}"),
                    "Add the referenced helper file or remove the reference.",
                );
            }
        }
        let scripts = root.join("scripts");
        let Ok(entries) = fs::read_dir(&scripts) else {
            return;
        };
        let mut entries = entries.filter_map(Result::ok).collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                continue;
            }
            if !is_executable(&metadata) {
                self.add(
                    false,
                    "LINT-SKILL-EXEC",
                    &path,
                    "skill script is not executable".into(),
                    "Mark the helper script executable without running it from the audit.",
                );
            }
        }
    }

    fn add(
        &mut self,
        error: bool,
        rule_id: &'static str,
        path: &Path,
        evidence: String,
        remediation: &'static str,
    ) {
        let path = self.label(path);
        if self.findings.iter().any(|finding| {
            finding.rule_id == rule_id && finding.path == path && finding.evidence == evidence
        }) {
            return;
        }
        self.findings.push(LintFinding {
            error,
            rule_id,
            path,
            evidence,
            remediation,
        });
    }

    fn label(&self, path: &Path) -> String {
        path.strip_prefix(&self.workspace)
            .map(|relative| {
                if relative.as_os_str().is_empty() {
                    "workspace".into()
                } else {
                    format!("workspace/{}", relative.display())
                }
            })
            .unwrap_or_else(|_| path.display().to_string())
    }
}

struct FrontmatterFields {
    missing_delimiters: bool,
    name: Option<String>,
    description: Option<String>,
}

struct PolarityRule {
    forbid: bool,
    object: String,
}

fn extract_frontmatter_fields(text: &str) -> FrontmatterFields {
    let normalized = text.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return FrontmatterFields {
            missing_delimiters: true,
            name: None,
            description: None,
        };
    };
    let Some((frontmatter, _)) = rest.split_once("\n---\n") else {
        return FrontmatterFields {
            missing_delimiters: true,
            name: None,
            description: None,
        };
    };
    let mut name = None;
    let mut description = None;
    if let Ok(value) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(frontmatter) {
        if let Some(mapping) = value.as_mapping() {
            name = mapping
                .get(serde_yaml_ng::Value::String("name".into()))
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned);
            description = mapping
                .get(serde_yaml_ng::Value::String("description".into()))
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned);
        }
    }
    FrontmatterFields {
        missing_delimiters: false,
        name,
        description,
    }
}

fn extract_polarity_rules(text: &str) -> Vec<PolarityRule> {
    let mut rules = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*', ' ']);
        let lower = trimmed.to_ascii_lowercase();
        let (forbid, rest) = if let Some(rest) = lower.strip_prefix("never ") {
            (true, rest)
        } else if let Some(rest) = lower.strip_prefix("do not ") {
            (true, rest)
        } else if let Some(rest) = lower.strip_prefix("must not ") {
            (true, rest)
        } else if let Some(rest) = lower.strip_prefix("always ") {
            (false, rest)
        } else if let Some(rest) = lower.strip_prefix("must ") {
            (false, rest)
        } else {
            continue;
        };
        let object = normalize_rule_object(rest);
        if object.len() >= 8 {
            rules.push(PolarityRule { forbid, object });
        }
    }
    rules
}

fn normalize_rule_object(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character.is_ascii_whitespace() {
                character.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn skill_roots(
    workspace: &Path,
    cwd: &Path,
    runtime_paths: &RuntimePaths,
    profile: &ActiveProfile,
    config: &CaConfig,
) -> Vec<PathBuf> {
    let mut roots = BTreeSet::new();
    let mut current = Some(cwd);
    while let Some(directory) = current {
        roots.insert(directory.join(".agents/skills"));
        if directory == workspace {
            break;
        }
        current = directory.parent();
    }
    roots.insert(workspace.join(".ca/skills"));
    if !matches!(profile, ActiveProfile::Bare) {
        roots.insert(runtime_paths.agent_user_skills_dir());
        roots.insert(runtime_paths.user_skills_dir());
        roots.insert(runtime_paths.home.join(".claude/skills"));
        roots.insert(runtime_paths.managed_skills_dir(profile));
        roots.insert(PathBuf::from("/etc/codex/skills"));
        for configured in &config.skills.compatibility_roots {
            roots.insert(if configured.is_absolute() {
                configured.clone()
            } else {
                workspace.join(configured)
            });
        }
    }
    roots.into_iter().collect()
}

fn discover_skill_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let metadata = match fs::symlink_metadata(root) {
        Ok(metadata) => metadata,
        Err(_) => return found,
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return found;
    }
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    while let Some((directory, depth)) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        let mut entries = entries.filter_map(Result::ok).collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                if depth < MAX_LINT_DEPTH {
                    pending.push((path, depth.saturating_add(1)));
                }
                continue;
            }
            if metadata.is_file() && entry.file_name() == "SKILL.md" {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn markdown_destinations(text: &str) -> Vec<String> {
    let mut destinations = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'[' {
            if let Some(close) = text[index + 1..].find(']') {
                let after = index + 1 + close + 1;
                if text[after..].starts_with('(') {
                    if let Some(end) = text[after + 1..].find(')') {
                        let destination = text[after + 1..after + 1 + end].trim();
                        if !destination.is_empty() {
                            destinations.push(destination.to_string());
                        }
                        index = after + 1 + end + 1;
                        continue;
                    }
                }
            }
        }
        index += 1;
    }
    destinations
}

fn backtick_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        rest = &rest[start + 1..];
        if rest.starts_with('`') {
            rest = &rest[1..];
            continue;
        }
        let Some(end) = rest.find('`') else {
            break;
        };
        let token = rest[..end].trim();
        if !token.is_empty() && !token.contains('\n') {
            tokens.push(token.to_string());
        }
        rest = &rest[end + 1..];
    }
    tokens
}

fn strip_fenced_code(text: &str) -> String {
    let mut output = String::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            output.push_str(line);
            output.push('\n');
        }
    }
    output
}

fn skip_destination(destination: &str) -> bool {
    let lower = destination.to_ascii_lowercase();
    destination.starts_with('#')
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || destination.contains("://")
}

fn looks_like_file_ref(token: &str) -> bool {
    if token.contains(' ')
        || token.contains('*')
        || token.contains('{')
        || token.contains('}')
        || token.starts_with('-')
        || token.starts_with('/')
        || token.starts_with('~')
        || skip_destination(token)
    {
        return false;
    }
    token.contains('/')
        || Path::new(token)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(
                    extension,
                    "md" | "rs" | "py" | "sh" | "toml" | "json" | "yml" | "yaml" | "txt" | "ca"
                )
            })
}

fn looks_like_skill_helper(token: &str) -> bool {
    let token = token.trim_start_matches("./");
    token.starts_with("scripts/")
        || token.starts_with("references/")
        || token.starts_with("templates/")
        || token.starts_with("assets/")
        || token == "agents/openai.yaml"
}

fn command_reference(token: &str) -> Option<String> {
    if !token.contains(' ') {
        return None;
    }
    let first = token.split_whitespace().next()?;
    if first.starts_with('-') || first.contains('=') {
        return None;
    }
    Some(first.to_string())
}

fn command_script_argument(token: &str) -> Option<String> {
    token
        .split_whitespace()
        .skip(1)
        .find(|argument| looks_like_file_ref(argument) && !argument.starts_with('-'))
        .map(ToOwned::to_owned)
}

fn command_exists(command: &str, workspace: &Path, relative_to: Option<&Path>) -> bool {
    if command == "ca" {
        return true;
    }
    if command.contains('/') {
        let candidate = if Path::new(command).is_absolute() {
            PathBuf::from(command)
        } else if let Some(parent) = relative_to {
            parent.join(command)
        } else {
            workspace.join(command)
        };
        return path_exists_nofollow(&candidate) || path_exists_nofollow(&workspace.join(command));
    }
    std::env::var_os("PATH")
        .map(|path| {
            std::env::split_paths(&path)
                .filter(|directory| directory.is_absolute())
                .any(|directory| directory.join(command).is_file())
        })
        .unwrap_or(false)
}

fn resolve_reference(from_file: &Path, workspace: &Path, reference: &str) -> PathBuf {
    let reference = reference.split('#').next().unwrap_or(reference);
    let reference = reference.split('?').next().unwrap_or(reference);
    let path = Path::new(reference);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    if let Some(parent) = from_file.parent() {
        let local = parent.join(path);
        if path_exists_nofollow(&local) {
            return local;
        }
    }
    workspace.join(path)
}

fn path_exists_nofollow(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn is_executable(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn read_bounded_nofollow(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?
    };
    #[cfg(not(unix))]
    let file = OpenOptions::new().read(true).open(path)?;
    let mut bytes = Vec::new();
    let mut reader: Take<_> = file.take(limit as u64);
    reader.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, RuntimePaths) {
        let fixture = tempfile::tempdir().unwrap();
        let workspace = fixture.path().join("workspace");
        let home = fixture.path().join("home");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(home.join(".config/ca")).unwrap();
        let runtime_paths = RuntimePaths::from_home(&home);
        (fixture, workspace, home, runtime_paths)
    }

    fn run_lint(workspace: &Path, runtime_paths: &RuntimePaths) -> Vec<LintFinding> {
        lint(LintRequest {
            workspace,
            cwd: workspace,
            runtime_paths,
            profile: &ActiveProfile::Default,
            config: &CaConfig::default(),
        })
    }

    fn write_skill(root: &Path, name: &str, description: &str, body: &str) {
        let directory = root.join(name);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n{body}\n"),
        )
        .unwrap();
    }

    #[test]
    fn harness_lint_clean_fixture_has_no_findings() {
        let (_fixture, workspace, _home, runtime_paths) = fixture();
        fs::write(
            workspace.join("AGENTS.md"),
            "Read [guide](docs/guide.md) and keep `docs/guide.md` current.\n",
        )
        .unwrap();
        fs::create_dir_all(workspace.join("docs")).unwrap();
        fs::write(workspace.join("docs/guide.md"), "ok\n").unwrap();
        write_skill(
            &workspace.join(".ca/skills"),
            "review",
            "Review a change",
            "Read the diff.",
        );
        let findings = run_lint(&workspace, &runtime_paths);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn harness_lint_flags_oversize_agents_md() {
        let (_fixture, workspace, _home, runtime_paths) = fixture();
        fs::write(
            workspace.join("AGENTS.md"),
            "x".repeat(MAX_INJECTED_AGENTS_MD_BYTES + 1),
        )
        .unwrap();
        let findings = run_lint(&workspace, &runtime_paths);
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule_id == "LINT-AGENTS-SIZE" && finding.error),
            "{findings:?}"
        );
    }

    #[test]
    fn harness_lint_flags_broken_relative_links() {
        let (_fixture, workspace, _home, runtime_paths) = fixture();
        fs::write(
            workspace.join("AGENTS.md"),
            "See [missing](docs/missing.md).\n",
        )
        .unwrap();
        let findings = run_lint(&workspace, &runtime_paths);
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule_id == "LINT-AGENTS-LINK" && finding.error),
            "{findings:?}"
        );
    }

    #[test]
    fn harness_lint_flags_missing_file_and_command_references() {
        let (_fixture, workspace, _home, runtime_paths) = fixture();
        fs::write(
            workspace.join("AGENTS.md"),
            "Open `docs/absent.md` and run `ca-audit-missing-cmd-xyz --help`.\n",
        )
        .unwrap();
        let findings = run_lint(&workspace, &runtime_paths);
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule_id == "LINT-AGENTS-FILE" && !finding.error),
            "{findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule_id == "LINT-AGENTS-CMD" && !finding.error),
            "{findings:?}"
        );
    }

    #[test]
    fn harness_lint_flags_nested_contradictory_rules() {
        let (_fixture, workspace, _home, runtime_paths) = fixture();
        fs::write(
            workspace.join("AGENTS.md"),
            "Always run cargo test before commit.\n",
        )
        .unwrap();
        fs::create_dir_all(workspace.join("nested")).unwrap();
        fs::write(
            workspace.join("nested/AGENTS.md"),
            "Never run cargo test before commit.\n",
        )
        .unwrap();
        let findings = run_lint(&workspace, &runtime_paths);
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule_id == "LINT-AGENTS-CONFLICT" && !finding.error),
            "{findings:?}"
        );
    }

    #[test]
    fn harness_lint_flags_missing_and_invalid_skill_frontmatter() {
        let (_fixture, workspace, _home, runtime_paths) = fixture();
        let missing = workspace.join(".ca/skills/missing");
        fs::create_dir_all(&missing).unwrap();
        fs::write(missing.join("SKILL.md"), "no frontmatter\n").unwrap();
        let invalid = workspace.join(".ca/skills/invalid");
        fs::create_dir_all(&invalid).unwrap();
        fs::write(invalid.join("SKILL.md"), "---\nname: invalid\n---\nbody\n").unwrap();
        let findings = run_lint(&workspace, &runtime_paths);
        assert!(
            findings.iter().any(|finding| {
                finding.rule_id == "LINT-SKILL-FRONTMATTER"
                    && finding.path.contains("missing")
                    && finding.error
            }),
            "{findings:?}"
        );
        assert!(
            findings.iter().any(|finding| {
                finding.rule_id == "LINT-SKILL-FRONTMATTER"
                    && finding.path.contains("invalid")
                    && finding.error
            }),
            "{findings:?}"
        );
    }

    #[test]
    fn harness_lint_flags_duplicate_skill_names_across_loaded_roots() {
        let (_fixture, workspace, home, runtime_paths) = fixture();
        write_skill(
            &workspace.join(".ca/skills"),
            "review",
            "Project review",
            "Project body.",
        );
        write_skill(
            &home.join(".config/ca/skills"),
            "review",
            "User review",
            "User body.",
        );
        let findings = run_lint(&workspace, &runtime_paths);
        assert!(
            findings
                .iter()
                .filter(|finding| finding.rule_id == "LINT-SKILL-DUP" && finding.error)
                .count()
                >= 2,
            "{findings:?}"
        );
    }

    #[test]
    fn harness_lint_flags_oversize_skill_body_and_long_description() {
        let (_fixture, workspace, _home, runtime_paths) = fixture();
        write_skill(
            &workspace.join(".ca/skills"),
            "huge",
            "Huge skill",
            &"b".repeat(MAX_SKILL_BYTES as usize + 8),
        );
        write_skill(
            &workspace.join(".ca/skills"),
            "wordy",
            &"d".repeat(MAX_SKILL_DESCRIPTION_CHARS + 1),
            "Body.",
        );
        let findings = run_lint(&workspace, &runtime_paths);
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule_id == "LINT-SKILL-SIZE" && finding.error),
            "{findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule_id == "LINT-SKILL-DESC" && finding.error),
            "{findings:?}"
        );
    }

    #[test]
    fn harness_lint_flags_missing_helpers_and_nonexecutable_scripts() {
        let (_fixture, workspace, _home, runtime_paths) = fixture();
        let skill = workspace.join(".ca/skills/deploy");
        fs::create_dir_all(skill.join("scripts")).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: deploy\ndescription: Deploy the service\n---\nRun `scripts/deploy.sh` and read [notes](references/notes.md).\n",
        )
        .unwrap();
        fs::write(skill.join("scripts/deploy.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(
            skill.join("scripts/deploy.sh"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let findings = run_lint(&workspace, &runtime_paths);
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule_id == "LINT-SKILL-HELPER" && finding.error),
            "{findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule_id == "LINT-SKILL-EXEC" && !finding.error),
            "{findings:?}"
        );
    }

    #[test]
    fn harness_lint_never_executes_skill_scripts() {
        let (_fixture, workspace, _home, runtime_paths) = fixture();
        let skill = workspace.join(".ca/skills/probe");
        fs::create_dir_all(skill.join("scripts")).unwrap();
        let marker = workspace.join("script-ran");
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: probe\ndescription: Probe script execution\n---\nRun `scripts/probe.sh`.\n",
        )
        .unwrap();
        fs::write(
            skill.join("scripts/probe.sh"),
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(
            skill.join("scripts/probe.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let _ = run_lint(&workspace, &runtime_paths);
        assert!(!marker.exists());
    }
}
