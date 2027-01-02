use serde::Serialize;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static PHASES: Mutex<Vec<PhaseSample>> = Mutex::new(Vec::new());
static FORCE: OnceLock<bool> = OnceLock::new();

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct PhaseSample {
    pub name: String,
    pub duration_us: u128,
    pub deferred: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct StartupReport {
    pub schema: &'static str,
    pub mode: String,
    pub total_us: u128,
    pub phases: Vec<PhaseSample>,
}

pub const SCHEMA: &str = "ca.startup-timing.v1";

pub const REQUIRED_PHASES: &[&str] = &[
    "config_load",
    "plugin_mcp_discovery",
    "skill_agents_scan",
    "memory_index_load",
    "workspace_scan",
    "session_load",
    "terminal_setup",
];

pub fn begin() {
    let _ = PROCESS_START.set(Instant::now());
}

pub fn force_enable() {
    let _ = FORCE.set(true);
    begin();
}

pub fn enabled() -> bool {
    FORCE.get().copied().unwrap_or(false)
        || std::env::var_os("CA_STARTUP_TIMING").is_some_and(|value| value != "0")
}

pub fn elapsed_us() -> u128 {
    PROCESS_START
        .get()
        .map(|start| start.elapsed().as_micros())
        .unwrap_or(0)
}

pub fn record(name: &str, duration_us: u128, deferred: bool) {
    if !enabled() {
        return;
    }
    PHASES
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .push(PhaseSample {
            name: name.to_string(),
            duration_us,
            deferred,
        });
}

pub fn span(name: &'static str) -> Span {
    Span {
        name,
        start: enabled().then(Instant::now),
        deferred: false,
    }
}

pub struct Span {
    name: &'static str,
    start: Option<Instant>,
    deferred: bool,
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some(start) = self.start {
            record(self.name, start.elapsed().as_micros(), self.deferred);
        }
    }
}

pub fn snapshot(mode: &str) -> StartupReport {
    let recorded = PHASES
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let mut phases = Vec::new();
    for sample in recorded {
        if let Some(existing) = phases
            .iter_mut()
            .find(|phase: &&mut PhaseSample| phase.name == sample.name)
        {
            existing.duration_us = existing.duration_us.saturating_add(sample.duration_us);
            existing.deferred |= sample.deferred;
        } else {
            phases.push(sample);
        }
    }
    for name in REQUIRED_PHASES {
        if !phases.iter().any(|phase| phase.name == *name) {
            phases.push(PhaseSample {
                name: (*name).to_string(),
                duration_us: 0,
                deferred: false,
            });
        }
    }
    StartupReport {
        schema: SCHEMA,
        mode: mode.to_string(),
        total_us: elapsed_us(),
        phases,
    }
}

pub fn render_text(report: &StartupReport) -> String {
    let mut lines = vec![
        "ca doctor · startup".to_string(),
        format!("mode {}", report.mode),
        format!("total {:.1} ms", report.total_us as f64 / 1000.0),
        String::new(),
    ];
    for phase in &report.phases {
        let suffix = if phase.deferred { " deferred" } else { "" };
        lines.push(format!(
            "{:<24} {:>8.1} ms{}",
            phase.name,
            phase.duration_us as f64 / 1000.0,
            suffix
        ));
    }
    lines.push(String::new());
    lines.join("\n")
}

pub fn publish(mode: &str) {
    if !enabled() {
        return;
    }
    let report = snapshot(mode);
    if std::env::var_os("CA_STARTUP_TIMING").is_some_and(|value| value != "0") {
        if let Ok(json) = serde_json::to_string(&report) {
            eprintln!("ca-startup-timing {json}");
        }
        if let Some(path) = timing_dump_path() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap_or_default());
        }
    }
}

fn timing_dump_path() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("CA_STARTUP_TIMING_FILE") {
        return Some(std::path::PathBuf::from(path));
    }
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".cache"))
        })?;
    Some(cache.join("ca-startup-timing.json"))
}

pub fn measure_doctor_startup(
    paths: &crate::runtime::RuntimePaths,
    profile: &crate::runtime::ActiveProfile,
    resume_session: Option<&str>,
    continue_last: bool,
    exclude_workspace_context: bool,
) -> Result<StartupReport, String> {
    force_enable();
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    if !paths.config_file.is_file() && matches!(profile, crate::runtime::ActiveProfile::Default) {
        return Err("config.toml is missing".into());
    }
    let config_store =
        crate::config::ConfigStore::for_read_only_load(paths.config_file.clone(), profile.clone());
    let mut config = {
        let _span = span("config_load");
        config_store.load().map_err(|error| error.to_string())?
    };
    let workspace = {
        let _span = span("workspace_scan");
        crate::workspace::WorkspaceContext::discover(&cwd).map_err(|error| error.to_string())?
    };
    {
        let _span = span("plugin_mcp_discovery");
        let _catalog =
            crate::plugin::compose_enabled_with_ephemeral(paths, profile, &mut config, &[])
                .map_err(|error| error.to_string())?;
        let sandbox = crate::sandbox::SandboxMode::parse(&config.agent.sandbox_mode);
        let _mcp = crate::mcp::McpManager::load_with_oauth_store(
            &config,
            workspace.clone(),
            sandbox,
            false,
            profile.clone(),
            crate::mcp_oauth::secret_store_for_profile(profile),
        )
        .map_err(|error| error.to_string())?;
    }
    {
        let _span = span("skill_agents_scan");
        let _skills = crate::skill_registry_for_context(
            paths,
            &workspace,
            &config,
            !exclude_workspace_context,
            true,
        );
        let _instructions = if exclude_workspace_context {
            crate::load_global_instruction_parts().join("\n\n")
        } else {
            crate::load_project_instructions_for_workspace(&workspace)
        };
        let _rules = if exclude_workspace_context {
            crate::rules::RuleRegistry::discover_user_only(&paths.home)
        } else {
            crate::rules::RuleRegistry::discover(paths, &workspace)
        };
    }
    {
        let _span = span("memory_index_load");
        let user = crate::memory::MemoryStore::user(paths, profile, false)
            .map_err(|error| error.to_string())?;
        let workspace_root = workspace
            .primary()
            .map(|root| root.path.as_path())
            .unwrap_or_else(|| workspace.cwd());
        let workspace_memory =
            crate::memory::MemoryStore::workspace(paths, profile, workspace_root, false)
                .map_err(|error| error.to_string())?;
        let user_records = user.load().map_err(|error| error.to_string())?;
        let workspace_records = if exclude_workspace_context {
            Vec::new()
        } else {
            workspace_memory.load().map_err(|error| error.to_string())?
        };
        let recall = crate::memory::MemoryRecall::from_records(
            config.memory.user.recall,
            config.memory.workspace.recall && !exclude_workspace_context,
            &user_records,
            &workspace_records,
        );
        let recall = if exclude_workspace_context {
            recall
        } else {
            recall.with_foreign(crate::foreign_knowledge::ForeignKnowledgeIndex::discover(
                &paths.home,
                workspace_root,
            ))
        };
        let _recall = recall.with_local_hybrid(paths, profile, config.memory.local_hybrid.as_ref());
    }
    let session_store = crate::session::SessionStore::with_archive(
        paths.sessions_dir.clone(),
        paths.archived_sessions_dir.clone(),
    );
    {
        let _span = span("session_load");
        let resume = if let Some(session) = resume_session {
            Some(session.to_string())
        } else if continue_last {
            session_store.list().ok().and_then(|sessions| {
                sessions
                    .into_iter()
                    .max_by(|left, right| {
                        left.updated_at
                            .cmp(&right.updated_at)
                            .then_with(|| right.id.cmp(&left.id))
                    })
                    .map(|summary| summary.storage_key)
            })
        } else {
            None
        };
        if let Some(session) = resume {
            session_store
                .load_recent(&session, crate::session::SESSION_HISTORY_PAGE_SIZE)
                .map_err(|error| error.to_string())?;
        }
    }
    {
        let _span = span("identity_inventory");
        let _ = session_store.prepare_identity_inventory();
    }
    {
        let _span = span("terminal_setup");
    }
    Ok(snapshot("doctor"))
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_phases() {
        force_enable();
        PHASES
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
    }

    #[test]
    fn startup_timing_records_required_phases_in_order() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        reset_phases();
        for name in REQUIRED_PHASES {
            record(name, 10, false);
        }
        let report = snapshot("test");
        let names: Vec<_> = report
            .phases
            .iter()
            .map(|phase| phase.name.as_str())
            .collect();
        assert_eq!(names, REQUIRED_PHASES);
        let text = render_text(&report);
        assert!(text.contains("ca doctor · startup"));
        for name in REQUIRED_PHASES {
            assert!(text.contains(name), "missing {name} in {text}");
        }
    }

    #[test]
    fn startup_timing_marks_deferred_work() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        reset_phases();
        record("identity_inventory", 0, true);
        let report = snapshot("test");
        assert!(report.phases[0].deferred);
        assert!(render_text(&report).contains("deferred"));
    }
}
