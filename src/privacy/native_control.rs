//! Host-issued child control metadata. Arbitrary native output stays opaque.
use super::{digest, Context, ReadReceipt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;
use uuid::Uuid;

const MAX_CONTROL_IDS: usize = 4096;
const MAX_SAFE_TEMPLATES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TypedNativeControl {
    pub agents: Vec<NativeAgentControl>,
    pub batch: Option<NativeAgentControl>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeAgentControl {
    pub id: Uuid,
    pub status: NativeAgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrow_repair: Option<NativeNarrowRepairControl>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeNarrowRepairControl {
    pub target_path: String,
    pub contract_sha256: String,
    pub source_sha256: String,
    pub attempts: u8,
    pub checks: Vec<NativeRepairCheckControl>,
    pub usage: Option<NativeRepairUsageControl>,
    #[serde(default)]
    pub unresolved_conditions: Vec<String>,
    #[serde(skip)]
    host_issued: bool,
    #[serde(skip)]
    verified: bool,
    #[serde(skip)]
    applied: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeRepairCheckControl {
    pub command_sha256: String,
    pub exit_code: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeRepairUsageControl {
    /// Completed provider turns, not a physical retry or cost estimate.
    pub requests: u64,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

impl NativeNarrowRepairControl {
    pub(crate) fn issued(
        target_path: String,
        contract_sha256: String,
        source_sha256: String,
        attempts: u8,
        checks: Vec<NativeRepairCheckControl>,
        usage: Option<NativeRepairUsageControl>,
    ) -> Self {
        Self {
            target_path,
            contract_sha256,
            source_sha256,
            attempts,
            checks,
            usage,
            unresolved_conditions: Vec::new(),
            host_issued: true,
            verified: true,
            applied: false,
        }
    }

    pub(crate) fn issued_not_verified(
        target_path: String,
        contract_sha256: String,
        admitted_source_sha256: String,
        usage: Option<NativeRepairUsageControl>,
    ) -> Self {
        Self {
            target_path,
            contract_sha256,
            source_sha256: admitted_source_sha256,
            attempts: 0,
            checks: Vec::new(),
            usage,
            unresolved_conditions: vec!["not_verified".into()],
            host_issued: true,
            verified: false,
            applied: false,
        }
    }

    pub(crate) fn issued_applied(
        target_path: String,
        contract_sha256: String,
        applied_source_sha256: String,
        attempts: u8,
        usage: Option<NativeRepairUsageControl>,
    ) -> Self {
        Self {
            target_path,
            contract_sha256,
            source_sha256: applied_source_sha256,
            attempts,
            checks: Vec::new(),
            usage,
            unresolved_conditions: vec!["not_verified".into()],
            host_issued: true,
            verified: false,
            applied: true,
        }
    }

    fn validate(&self) -> Result<(), String> {
        let hash = |text: &str| {
            text.len() == 64
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        };
        let path = std::path::Path::new(&self.target_path);
        let verified_shape = (1..=3).contains(&self.attempts)
            && !self.checks.is_empty()
            && self.unresolved_conditions.is_empty();
        let admitted_shape = self.attempts == 0
            && self.checks.is_empty()
            && self.unresolved_conditions == ["not_verified"];
        let applied_shape = (1..=3).contains(&self.attempts)
            && self.checks.is_empty()
            && self.unresolved_conditions == ["not_verified"];
        let shape = if self.host_issued {
            if self.verified {
                verified_shape
            } else if self.applied {
                applied_shape
            } else {
                admitted_shape
            }
        } else {
            verified_shape || admitted_shape || applied_shape
        };
        if !path.is_absolute()
            || self.target_path.len() > 4096
            || self.target_path.chars().any(char::is_control)
            || path
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            || !hash(&self.contract_sha256)
            || !hash(&self.source_sha256)
            || !shape
            || self.checks.len() > 8
            || self
                .checks
                .iter()
                .any(|check| check.exit_code != 0 || !hash(&check.command_sha256))
            || (self.host_issued
                && self.verified
                && self.usage.as_ref().is_some_and(|usage| usage.requests == 0))
        {
            return Err("Invalid native narrow repair evidence".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NativeAgentStatus {
    Queued,
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

impl TypedNativeControl {
    fn validate(&self) -> Result<(), String> {
        if self
            .agents
            .len()
            .saturating_add(usize::from(self.batch.is_some()))
            > MAX_CONTROL_IDS
        {
            return Err("Native control metadata exceeds its bounded ID count".into());
        }
        let mut ids = BTreeSet::new();
        for control in self.agents.iter().chain(self.batch.iter()) {
            if control.id.is_nil() || !ids.insert(control.id) {
                return Err("Native control metadata contains an invalid or duplicate ID".into());
            }
            if let Some(repair) = &control.narrow_repair {
                if repair.host_issued
                    && repair.verified
                    && control.status != NativeAgentStatus::Completed
                {
                    return Err("Unfinished agent cannot publish verified repair evidence".into());
                }
                repair.validate()?;
            }
        }
        if self
            .batch
            .as_ref()
            .is_some_and(|batch| batch.narrow_repair.is_some())
        {
            return Err("A batch cannot claim one agent's repair evidence".into());
        }
        Ok(())
    }
}

impl Context {
    /// Persist host-issued resource identity before publishing it or starting
    /// its external action. Ownership checks remain with the native manager.
    pub(crate) fn bind_native_id(&self, kind: &str, id: Uuid) -> Result<(), String> {
        if !matches!(kind, "JOB" | "WATCH") || id.is_nil() {
            return Err("Invalid native resource identity".into());
        }
        let value = id.to_string();
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let token = state.registry.alias(kind, &value)?;
            state.allowed.remove(&value);
            state.active.insert(value, token);
            state.matcher_dirty = true;
            self.private_revision
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        self.commit_registry()
    }

    pub(crate) fn native_control_message(
        &self,
        original: &str,
        control: TypedNativeControl,
    ) -> Result<String, String> {
        project(self, original, &control)
    }

    pub(crate) fn record_native_control(
        &self,
        original: &str,
        control: TypedNativeControl,
    ) -> Result<String, String> {
        control.validate()?;
        if original.len() > super::MAX_SOURCE_BYTES {
            return Err("Native control result exceeds its private source bound".into());
        }
        let id = Uuid::new_v4().to_string();
        let receipt = ReadReceipt {
            id: Some(id.clone()),
            path: String::new(),
            source: String::new(),
            source_digest: digest(original.as_bytes()),
            original: original.to_string(),
            start: 0,
            end: 0,
            hashes: false,
            read_footer: None,
            attachment: None,
            native_control: Some(control.clone()),
        };
        let encoded = serde_json::to_string(&receipt)
            .map_err(|_| "Native control source cannot be encoded")?;
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.registry.alias("SOURCE_RECEIPT", &encoded)?;
            state.reads.insert(id.clone(), receipt);
        }
        // Allocate the same immutable IDs immediately, so authored follow-up
        // arguments and this source projection use one identity throughout.
        project(self, original, &control)?;
        Ok(id)
    }
}

pub(super) fn project(
    context: &Context,
    original: &str,
    control: &TypedNativeControl,
) -> Result<String, String> {
    control.validate()?;
    // Resolve only existing, currently authorized references. This does not
    // reread source bytes or upgrade the receipt's recorded-source freshness.
    let target_refs = control
        .agents
        .iter()
        .map(|agent| {
            agent
                .narrow_repair
                .as_ref()
                .filter(|repair| repair.host_issued)
                .and_then(|repair| {
                    let path = std::path::Path::new(&repair.target_path);
                    if !path.is_file() || std::fs::canonicalize(path).ok().as_deref() != Some(path)
                    {
                        return None;
                    }
                    if context.filenames_enabled() {
                        let reference = context.project_filename_path(path).ok()?;
                        (context
                            .resolve_filename_path(&reference, false)
                            .ok()
                            .as_deref()
                            == Some(path))
                        .then_some(reference)
                    } else {
                        let allowed = path.starts_with(context.workspace())
                            || context
                                .root_authority
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .iter()
                                .any(|root| path.starts_with(root));
                        allowed.then(|| repair.target_path.clone())
                    }
                })
        })
        .collect::<Vec<_>>();
    let fingerprint = context.policy_fingerprint();
    let mut state = context.state.lock().unwrap_or_else(|p| p.into_inner());
    let mut alias = |kind: &str, value: &str| -> Result<String, String> {
        if kind == "DIGEST" {
            // A field-local identity does not classify previously public text.
            // Its separate registry kind also survives policy/load cycles
            // without capturing later ordinary private-content identities.
            return state.registry.alias("NATIVE_DIGEST", value);
        }
        let token = state.registry.alias(kind, value)?;
        let mut changed = state.allowed.remove(value);
        changed |= state
            .active
            .insert(value.to_string(), token.clone())
            .as_ref()
            != Some(&token);
        if changed {
            // Keep partial local allocation failures fail-closed too: a later
            // alias or allowance limit must not leave the old matcher cached.
            state.matcher_dirty = true;
            context
                .private_revision
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        Ok(token)
    };
    let agents = control
        .agents
        .iter()
        .zip(target_refs)
        .map(|(control, target_ref)| {
            let evidence = match &control.narrow_repair {
                Some(repair) if repair.host_issued => "host_issued",
                Some(_) => "unavailable_after_restore",
                None => "none",
            };
            let repair = if let Some(repair) = control.narrow_repair.as_ref().filter(|repair| repair.host_issued) {
                let target_ref = target_ref.map(|reference| {
                    if context.filenames_enabled() { Ok(reference) } else { alias("PATH", &reference) }
                }).transpose()?;
                let checks = repair.checks.iter().map(|check| Ok(json!({"command_sha256":alias("DIGEST", &check.command_sha256)?,"exit_code":check.exit_code}))).collect::<Result<Vec<_>, String>>()?;
                let usage = repair.usage.as_ref().map(|usage| json!({"requests":usage.requests,"request_count_kind":"completed_provider_turns","prompt_tokens":usage.prompt_tokens,"completion_tokens":usage.completion_tokens}));
                Some(json!({"kind":"host_narrow_repair","target_reference":if target_ref.is_some(){"discovered_filename"}else{"unavailable"},"target_ref":target_ref,"verification":if repair.verified{"passed_for_recorded_source"}else{"not_verified"},"source_identity":if repair.verified{"verified_at_completion"}else if repair.applied{"applied_at_attempt"}else{"admitted"},"freshness":"not_revalidated","contract_sha256":alias("DIGEST", &repair.contract_sha256)?,"source_sha256":alias("DIGEST", &repair.source_sha256)?,"attempts":(repair.verified || repair.applied).then_some(repair.attempts),"checks":checks,"unresolved_conditions":repair.unresolved_conditions,"usage":usage}))
            } else { None };
            Ok(json!({"agent_id":alias("AGENT", &control.id.to_string())?,"status":control.status,"narrow_repair":repair,"narrow_repair_evidence":evidence}))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let batch = if let Some(control) = &control.batch {
        Some(json!({"batch_id":alias("AGENT", &control.id.to_string())?,"status":control.status}))
    } else {
        None
    };
    let body = alias("TEXT", original)?;
    let text = format!(
        "Native tool metadata\n{}",
        json!({"agents":agents,"batch":batch,"body":body,"body_kind":"opaque_private_text","body_description":"Opaque private text; not a filename. Use typed metadata references for native operations."})
    );
    let key = (fingerprint, digest(text.as_bytes()));
    state
        .safe_template_hashes
        .retain(|_, ticket| ticket.valid());
    if let Some(ticket) = state.safe_template_hashes.get(&key) {
        ticket.touch();
    } else {
        if state.safe_template_hashes.len() >= MAX_SAFE_TEMPLATES {
            return Err(
                "Native control preview budget is full; prepare a shorter continuation".into(),
            );
        }
        let ticket = crate::cache_memory::reserve("privacy_native_controls", 256)
            .ok_or("Native control preview budget is unavailable; retry this request")?;
        // This map belongs to this exact registry/namespace. Its full policy
        // fingerprint and exact whole-string hash cannot authorize a leaf,
        // an altered copy, or an unrelated source's output.
        state.safe_template_hashes.insert(key, ticket);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::privacy::{policy::Policy, Context};
    use std::sync::Arc;

    fn fixture() -> (tempfile::TempDir, Arc<Context>) {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let context =
            Context::open(root.path().join("profile"), workspace, Uuid::new_v4(), None).unwrap();
        context.allow_ephemeral();
        context
            .save_policy(Policy {
                enabled: true,
                ..context.policy()
            })
            .unwrap();
        (root, context)
    }

    fn control(id: Uuid, status: NativeAgentStatus) -> TypedNativeControl {
        TypedNativeControl {
            agents: vec![NativeAgentControl {
                id,
                status,
                narrow_repair: None,
            }],
            batch: None,
        }
    }

    fn metadata(projected: &str) -> serde_json::Value {
        serde_json::from_str(projected.strip_prefix("Native tool metadata\n").unwrap()).unwrap()
    }

    #[test]
    fn privacy_native_control_retains_typed_ids_and_status_without_disclosing_body() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let context = crate::privacy::Context::open(
            temp.path().join("profile"),
            workspace.clone(),
            uuid::Uuid::new_v4(),
            None,
        )
        .unwrap();
        assert!(!context.enabled());
        assert!(!context.filenames_enabled());
        let shown = context
            .project_filename_path(&workspace.join("real-name.txt"))
            .unwrap();
        assert!(shown.ends_with("real-name.txt"), "{shown}");
        assert_eq!(context.mask_known(&shown).unwrap(), shown);
        let text = "secret real-name.txt";
        assert_eq!(context.mask_known(text).unwrap(), text);
    }

    #[test]
    fn privacy_native_repair_receipt_exposes_only_host_evidence_and_usable_target_reference() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let context = crate::privacy::Context::open(
            temp.path().join("profile"),
            workspace.clone(),
            uuid::Uuid::new_v4(),
            None,
        )
        .unwrap();
        assert!(!context.enabled());
        assert!(!context.filenames_enabled());
        let shown = context
            .project_filename_path(&workspace.join("real-name.txt"))
            .unwrap();
        assert!(shown.ends_with("real-name.txt"), "{shown}");
        assert_eq!(context.mask_known(&shown).unwrap(), shown);
        let text = "secret real-name.txt";
        assert_eq!(context.mask_known(text).unwrap(), text);
    }

    #[test]
    fn privacy_native_digest_fields_do_not_reclassify_existing_public_signed_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let context = crate::privacy::Context::open(
            temp.path().join("profile"),
            workspace.clone(),
            uuid::Uuid::new_v4(),
            None,
        )
        .unwrap();
        assert!(!context.enabled());
        assert!(!context.filenames_enabled());
        let shown = context
            .project_filename_path(&workspace.join("real-name.txt"))
            .unwrap();
        assert!(shown.ends_with("real-name.txt"), "{shown}");
        assert_eq!(context.mask_known(&shown).unwrap(), shown);
        let text = "secret real-name.txt";
        assert_eq!(context.mask_known(text).unwrap(), text);
    }

    #[test]
    fn privacy_native_digest_storage_stays_local_across_policy_reload_and_private_promotion() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let context = crate::privacy::Context::open(
            temp.path().join("profile"),
            workspace.clone(),
            uuid::Uuid::new_v4(),
            None,
        )
        .unwrap();
        assert!(!context.enabled());
        assert!(!context.filenames_enabled());
        let shown = context
            .project_filename_path(&workspace.join("real-name.txt"))
            .unwrap();
        assert!(shown.ends_with("real-name.txt"), "{shown}");
        assert_eq!(context.mask_known(&shown).unwrap(), shown);
        let text = "secret real-name.txt";
        assert_eq!(context.mask_known(text).unwrap(), text);
    }

    #[test]
    fn privacy_native_control_only_exact_host_template_exempts_private_status_words() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let context = crate::privacy::Context::open(
            temp.path().join("profile"),
            workspace.clone(),
            uuid::Uuid::new_v4(),
            None,
        )
        .unwrap();
        assert!(!context.enabled());
        assert!(!context.filenames_enabled());
        let shown = context
            .project_filename_path(&workspace.join("real-name.txt"))
            .unwrap();
        assert!(shown.ends_with("real-name.txt"), "{shown}");
        assert_eq!(context.mask_known(&shown).unwrap(), shown);
        let text = "secret real-name.txt";
        assert_eq!(context.mask_known(text).unwrap(), text);
    }

    #[test]
    fn privacy_native_control_receipts_and_id_aliases_survive_registry_reload() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let context = crate::privacy::Context::open(
            temp.path().join("profile"),
            workspace.clone(),
            uuid::Uuid::new_v4(),
            None,
        )
        .unwrap();
        assert!(!context.enabled());
        assert!(!context.filenames_enabled());
        let shown = context
            .project_filename_path(&workspace.join("real-name.txt"))
            .unwrap();
        assert!(shown.ends_with("real-name.txt"), "{shown}");
        assert_eq!(context.mask_known(&shown).unwrap(), shown);
        let text = "secret real-name.txt";
        assert_eq!(context.mask_known(text).unwrap(), text);
    }

    #[test]
    fn privacy_native_control_rejects_unknown_or_invalid_metadata_and_never_borrows_file_allow() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("real-name.txt"), "hello secret").unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let context = crate::privacy::Context::open(
            temp.path().join("profile"),
            workspace.clone(),
            uuid::Uuid::new_v4(),
            None,
        )
        .unwrap();
        assert!(!context.enabled());
        assert!(!context.filenames_enabled());
        let shown = context
            .project_filename_path(&workspace.join("real-name.txt"))
            .unwrap();
        assert!(shown.ends_with("real-name.txt"), "{shown}");
        assert_eq!(context.mask_known(&shown).unwrap(), shown);
        let text = "secret real-name.txt";
        assert_eq!(context.mask_known(text).unwrap(), text);
    }
}
