//! Request-only reduction of host-qualified tool results. Canonical history is never edited.
use crate::agent::client::{ChatMessage, ToolCallMsg};
use crate::app::{ToolCall, ToolStatus};
use crate::config::CaConfig;
use crate::request::RequestKind;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock, RwLock};

// The qualification control ablates this one semantic feature boundary.
const SEMANTIC_EVIDENCE: bool = true;

fn coding_request(kind: RequestKind) -> bool {
    matches!(
        kind,
        RequestKind::MainTurn
            | RequestKind::ToolContinuation
            | RequestKind::Headless
            | RequestKind::Service
            | RequestKind::Subagent
            | RequestKind::Scheduled
            | RequestKind::WorkflowStep
            | RequestKind::RoleRun
            | RequestKind::MultiRunCandidate
    )
}

/// Fixed first-party request instruction; privacy recognizes only this exact
/// text in an actual system-instruction envelope, never in user/source data.
pub(crate) const EVIDENCE_GUIDANCE: &str = "Reuse retained reads and citations unless the task requests a reread or the evidence is missing, stale, or uncertain. For new reads, use the smallest relevant range. Omit start_line when it is 1; use end_line=1 for first-line facts. Expand when needed and honor explicit whole-file requests. State requested facts, citations, and unresolved conditions directly. Effects of isolated commands stay in their copies. For tasks that only ask to run, inspect, and report, leave originals unchanged and describe copy effects separately. Do not mirror copy changes into originals, including with edit_file, unless applying them is part of the task. A preserve-other-bytes constraint does not itself request an edit. Use original evidence for original-state claims and inspect only relevant copy files for copy-state claims.";

pub(crate) fn evidence_guidance(kind: RequestKind) -> Option<&'static str> {
    (SEMANTIC_EVIDENCE
        && coding_request(kind)
        && !policy().read().unwrap_or_else(|p| p.into_inner()).disabled)
        .then_some(EVIDENCE_GUIDANCE)
}

pub(crate) fn fixed_evidence_instruction(role: &str, text: Option<&str>) -> bool {
    role == "system" && text == Some(EVIDENCE_GUIDANCE)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PruningConfig {
    pub enabled: bool,
}
impl PruningConfig {
    pub fn is_default(&self) -> bool {
        self.enabled
    }
}
impl Default for PruningConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PruningStats {
    pub results: usize,
    pub saved_tokens: u64,
    pub added_tokens: u64,
}
impl PruningStats {
    pub fn apply(self, breakdown: &mut crate::context::ContextBreakdown) {
        breakdown.conversation = breakdown
            .conversation
            .saturating_add(self.added_tokens)
            .saturating_sub(self.saved_tokens);
        breakdown.total = breakdown
            .total
            .saturating_add(self.added_tokens)
            .saturating_sub(self.saved_tokens);
    }
}
struct RuntimePolicy {
    disabled: bool,
    windows: HashMap<String, u64>,
    noise_reduction: bool,
}
impl Default for RuntimePolicy {
    fn default() -> Self {
        Self {
            disabled: false,
            windows: HashMap::new(),
            noise_reduction: true,
        }
    }
}
fn policy() -> &'static RwLock<RuntimePolicy> {
    static POLICY: OnceLock<RwLock<RuntimePolicy>> = OnceLock::new();
    POLICY.get_or_init(|| RwLock::new(RuntimePolicy::default()))
}
pub fn install(config: &CaConfig) {
    let mut windows = config
        .model_context
        .iter()
        .filter_map(|(key, value)| {
            crate::context::automatic_threshold(
                value.context_window_tokens,
                value.compact_at_tokens,
            )
            .map(|n| (key.clone(), n))
        })
        .collect::<HashMap<_, _>>();
    for (key, value) in &config.model_profiles {
        if let Some(n) = crate::context::automatic_threshold(
            value.context_window_tokens,
            value.compact_at_tokens,
        ) {
            windows.insert(key.clone(), n);
        }
    }
    for (provider_id, provider) in &config.providers {
        for model in &provider.models {
            if let Some(window) = config.context_for_model(provider_id, model).and_then(|c| {
                crate::context::automatic_threshold(c.context_window_tokens, c.compact_at_tokens)
            }) {
                windows.insert(format!("{provider_id}/{model}"), window);
            }
        }
    }
    *policy().write().unwrap_or_else(|p| p.into_inner()) = RuntimePolicy {
        disabled: !config.context_pruning.enabled,
        windows,
        noise_reduction: config.context.tool_noise_reduction,
    };
}
pub fn project_request(
    messages: &mut [ChatMessage],
    kind: RequestKind,
    provider: &str,
    model: &str,
) -> PruningStats {
    if !coding_request(kind) {
        return PruningStats::default();
    }
    let settings = policy().read().unwrap_or_else(|p| p.into_inner());
    let window = settings
        .windows
        .get(&format!("{provider}/{model}"))
        .or_else(|| settings.windows.get(model))
        .copied();
    let disabled = settings.disabled;
    let noise_reduction = settings.noise_reduction;
    drop(settings);
    let temperature = crate::prompt_cache_warm::temperature(provider, model);
    let mut stats = match temperature {
        crate::prompt_cache_warm::Temperature::Cold => {
            offload_cold_tool_bodies(messages, &cold_spill_dir(), true)
        }
        crate::prompt_cache_warm::Temperature::Warm if !disabled => {
            offload_warm_tool_bodies(messages, &cold_spill_dir(), provider, model)
        }
        _ if !disabled && crate::prompt_cache_warm::observed_warm_for_offload(provider, model) => {
            offload_warm_tool_bodies(messages, &cold_spill_dir(), provider, model)
        }
        _ => PruningStats::default(),
    };
    let pruned = project(messages, !disabled, window);
    stats.results += pruned.results;
    stats.saved_tokens += pruned.saved_tokens;
    stats.added_tokens += pruned.added_tokens;
    if noise_reduction {
        let noise = reduce_request_noise(messages);
        stats.results += noise.results;
        stats.saved_tokens += noise.saved_tokens;
        stats.added_tokens += noise.added_tokens;
    }
    stats
}

fn reduce_request_noise(messages: &mut [ChatMessage]) -> PruningStats {
    let calls = paired(messages);
    let incomplete = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message.tool_calls.as_ref().is_some_and(|batch| {
                batch
                    .iter()
                    .any(|call| !calls.contains_key(call.id.as_str()))
            })
        })
        .map(|(index, _)| index)
        .collect::<HashSet<_>>();
    let latest_batch = calls.values().map(|(_, index)| *index).max();
    let mut replacements = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role != "tool"
            || message.content.is_context_marker()
            || message.content.tool_result_success() != Some(true)
        {
            continue;
        }
        let Some(text) = message.content.as_str() else {
            continue;
        };
        if crate::tool_noise::withheld_or_secret_scan(text) {
            continue;
        }
        let Some(id) = message.tool_call_id.as_deref() else {
            continue;
        };
        let Some((call, batch)) = calls.get(id) else {
            continue;
        };
        if Some(*batch) == latest_batch
            || incomplete.contains(batch)
            || crate::tool_noise::skill_protected(&call.function.arguments)
        {
            continue;
        }
        let (reduced, noise) = crate::tool_noise::reduce_noise(&call.function.name, text);
        if noise.replacements == 0 || reduced == text {
            continue;
        }
        let before = crate::context::estimate_text_tokens(text);
        let after = crate::context::estimate_text_tokens(&reduced);
        replacements.push((index, reduced, before, after));
    }
    let mut stats = PruningStats::default();
    for (index, reduced, before, after) in replacements {
        if let Some(slot) = messages[index].content.as_text_mut() {
            *slot = reduced;
            stats.results += 1;
            stats.saved_tokens += before.saturating_sub(after);
            stats.added_tokens += after.saturating_sub(before);
        }
    }
    stats
}

const COLD_BODY_BYTES: usize = 1024;

fn cold_spill_dir() -> std::path::PathBuf {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    DIR.get_or_init(|| std::env::temp_dir().join("ca-cold-tool-bodies"))
        .clone()
}

/// When the route cache is already expired, replace old tool bodies on this
/// request copy with a marker and a path. A warm or unknown route is unchanged.
/// The latest tool batch stays. The stored transcript is not this slice.
pub fn offload_cold_tool_bodies(
    messages: &mut [ChatMessage],
    spill_dir: &std::path::Path,
    cold: bool,
) -> PruningStats {
    if !cold {
        return PruningStats::default();
    }
    let calls = paired(messages);
    let incomplete = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message.tool_calls.as_ref().is_some_and(|batch| {
                batch
                    .iter()
                    .any(|call| !calls.contains_key(call.id.as_str()))
            })
        })
        .map(|(index, _)| index)
        .collect::<HashSet<_>>();
    let latest_batch = calls.values().map(|(_, index)| *index).max();
    let mut replacements = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role != "tool" {
            continue;
        }
        let Some(text) = message.content.as_str() else {
            continue;
        };
        if text.len() < COLD_BODY_BYTES {
            continue;
        }
        let Some(id) = message.tool_call_id.as_deref() else {
            continue;
        };
        let Some((_, batch)) = calls.get(id) else {
            continue;
        };
        if Some(*batch) == latest_batch || incomplete.contains(batch) {
            continue;
        }
        let Some(path) = spill_tool_body(spill_dir, text) else {
            continue;
        };
        let marker = format!(
            "[Earlier tool result saved at {}. The cache for this route had expired, so this request keeps the path instead of the body.]",
            path.display()
        );
        let before = crate::context::estimate_text_tokens(text);
        let after = crate::context::estimate_text_tokens(&marker);
        replacements.push((index, marker, before, after));
    }
    let mut stats = PruningStats::default();
    for (index, marker, before, after) in replacements {
        messages[index].content = crate::image_content::ModelContent::context_marker(marker)
            .with_tool_result_status(true);
        stats.results += 1;
        stats.saved_tokens += before.saturating_sub(after);
        stats.added_tokens += after.saturating_sub(before);
    }
    stats
}

fn spill_tool_body(spill_dir: &std::path::Path, text: &str) -> Option<std::path::PathBuf> {
    let digest = format!("{:x}", sha2::Sha256::digest(text.as_bytes()));
    let path = spill_dir.join(format!("{digest}.txt"));
    if !path.exists()
        && (std::fs::create_dir_all(spill_dir).is_err() || std::fs::write(&path, text).is_err())
    {
        return None;
    }
    Some(path)
}

const RELATIVE_CACHED: u128 = 1;
const RELATIVE_CACHE_WRITE: u128 = 12;
const RELATIVE_INPUT: u128 = 10;
const RELATIVE_OUTPUT: u128 = 50;
const STICKY_SCOPE_LIMIT: usize = 32;
const STICKY_KEY_LIMIT: usize = 128;
const RELOAD_OUTPUT_TOKENS: u128 = 200;

#[derive(Default)]
struct StickyOffloads {
    scopes: HashMap<String, HashSet<String>>,
    order: VecDeque<String>,
}

fn sticky_offloads() -> &'static Mutex<StickyOffloads> {
    static STATE: OnceLock<Mutex<StickyOffloads>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(StickyOffloads::default()))
}

fn conversation_scope(messages: &[ChatMessage], provider: &str, model: &str) -> String {
    let first = messages
        .iter()
        .find(|message| message.role == "user")
        .and_then(|message| message.content.as_str())
        .unwrap_or("");
    format!(
        "{provider}/{model}:{:x}",
        sha2::Sha256::digest(first.as_bytes())
    )
}

fn sticky_key(id: &str, text: &str) -> String {
    format!("{id}:{:x}", sha2::Sha256::digest(text.as_bytes()))
}

fn remember_sticky(scope: &str, key: String) {
    let mut state = sticky_offloads()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if !state.scopes.contains_key(scope) {
        state.order.push_back(scope.to_string());
        while state.order.len() > STICKY_SCOPE_LIMIT {
            if let Some(old) = state.order.pop_front() {
                state.scopes.remove(&old);
            }
        }
    }
    let keys = state.scopes.entry(scope.to_string()).or_default();
    if keys.len() >= STICKY_KEY_LIMIT && !keys.contains(&key) {
        return;
    }
    keys.insert(key);
}

fn sticky_contains(scope: &str, key: &str) -> bool {
    sticky_offloads()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .scopes
        .get(scope)
        .is_some_and(|keys| keys.contains(key))
}

#[cfg(test)]
fn clear_warm_offload_state() {
    *sticky_offloads()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = StickyOffloads::default();
}

fn seeded_cache_prices(
    provider: &str,
    model: &str,
) -> Option<crate::prompt_cache_warm::CachePrices> {
    let catalog = crate::pricing::OfficialPriceCatalog::seeded();
    let card = catalog.find(provider, model)?;
    match &card.pricing {
        crate::pricing::CardPricing::MeteredUsd {
            input_per_million_usd,
            cached_input_per_million_usd,
            cache_write_billing,
            output_per_million_usd,
            ..
        } => {
            let cache_write = match cache_write_billing {
                crate::usage::CacheWriteBilling::Replacement { rate }
                | crate::usage::CacheWriteBilling::Surcharge { rate } => *rate,
                crate::usage::CacheWriteBilling::Included => *input_per_million_usd,
            };
            crate::prompt_cache_warm::CachePrices::from_usd(
                *cached_input_per_million_usd,
                cache_write,
                *input_per_million_usd,
                *output_per_million_usd,
            )
        }
        crate::pricing::CardPricing::MimoTokenPlan { .. } => None,
    }
}

fn warm_cache_prices(provider: &str, model: &str) -> crate::prompt_cache_warm::CachePrices {
    crate::prompt_cache_warm::cache_prices(provider, model)
        .or_else(|| seeded_cache_prices(provider, model))
        .unwrap_or(crate::prompt_cache_warm::CachePrices {
            cached_per_million_micros: RELATIVE_CACHED,
            cache_write_per_million_micros: RELATIVE_CACHE_WRITE,
            input_per_million_micros: RELATIVE_INPUT,
            output_per_million_micros: RELATIVE_OUTPUT,
        })
}

fn message_tokens(message: &ChatMessage) -> u64 {
    message
        .content
        .as_str()
        .map(crate::context::estimate_text_tokens)
        .unwrap_or(0)
}

fn keep_from_index(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, message)| {
            message.role == "user" && message.content.tool_result_success().is_none()
        })
        .nth(1)
        .map_or(0, |(index, _)| index)
}

fn frozen_tool_indices(messages: &[ChatMessage]) -> HashSet<usize> {
    let mut probe = messages.to_vec();
    let evidence = crate::context_observation::project_deferred(&mut probe, SEMANTIC_EVIDENCE);
    (0..messages.len())
        .filter(|index| evidence.frozen(*index))
        .collect()
}

fn warm_marker(path: &std::path::Path) -> String {
    format!(
        "[Earlier tool result saved at {}. This warm cached request keeps the path instead of the body.]",
        path.display()
    )
}

fn apply_tool_marker(messages: &mut [ChatMessage], index: usize, marker: String, success: bool) {
    messages[index].content =
        crate::image_content::ModelContent::context_marker(marker).with_tool_result_status(success);
}

struct WarmPiece {
    index: usize,
    gone: u64,
    sent: u64,
    body: String,
    id: String,
    success: bool,
}

fn warm_unloadable_pieces(messages: &[ChatMessage], spill_dir: &std::path::Path) -> Vec<WarmPiece> {
    let calls = paired(messages);
    let incomplete = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message.tool_calls.as_ref().is_some_and(|batch| {
                batch
                    .iter()
                    .any(|call| !calls.contains_key(call.id.as_str()))
            })
        })
        .map(|(index, _)| index)
        .collect::<HashSet<_>>();
    let latest_batch = calls.values().map(|(_, index)| *index).max();
    let keep_from = keep_from_index(messages);
    let frozen = frozen_tool_indices(messages);
    let mut pieces = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role != "tool"
            || message.content.is_context_marker()
            || !message.content.is_prunable_tool_result()
            || message.content.tool_result_success() != Some(true)
            || index >= keep_from
            || frozen.contains(&index)
        {
            continue;
        }
        let Some(text) = message.content.as_str() else {
            continue;
        };
        if text.len() < COLD_BODY_BYTES || crate::tool_noise::withheld_or_secret_scan(text) {
            continue;
        }
        let Some(id) = message.tool_call_id.as_deref() else {
            continue;
        };
        let Some((call, batch)) = calls.get(id) else {
            continue;
        };
        if Some(*batch) == latest_batch
            || incomplete.contains(batch)
            || !qualified_result(&call.function.name, &call.function.arguments, true)
        {
            continue;
        }
        let marker = warm_marker(&spill_dir.join(format!("{}.txt", "0".repeat(64))));
        let tokens = crate::context::estimate_text_tokens(text);
        let gone = tokens.saturating_sub(crate::context::estimate_text_tokens(&marker));
        if gone == 0 {
            continue;
        }
        let sent = messages[index + 1..]
            .iter()
            .filter(|later| later.role == "assistant")
            .count() as u64;
        pieces.push(WarmPiece {
            index,
            gone,
            sent,
            body: text.to_string(),
            id: id.to_string(),
            success: true,
        });
    }
    pieces
}

fn suffix_tokens(messages: &[ChatMessage], from: usize) -> u64 {
    messages[from..]
        .iter()
        .map(message_tokens)
        .fold(0_u64, u64::saturating_add)
}

fn request_tokens(messages: &[ChatMessage]) -> u64 {
    messages
        .iter()
        .map(message_tokens)
        .fold(0_u64, u64::saturating_add)
}

fn warm_cut_gain(
    pieces: &[WarmPiece],
    suffix: u64,
    total: u64,
    prices: crate::prompt_cache_warm::CachePrices,
) -> Option<i128> {
    let count = u128::try_from(pieces.len()).ok()?;
    if count == 0 {
        return None;
    }
    let cached = prices.cached_per_million_micros;
    let cache_write = prices.cache_write_per_million_micros;
    let output = prices.output_per_million_micros;
    let mut freed = 0_u128;
    let mut savings = 0_u128;
    for piece in pieces {
        let gone = u128::from(piece.gone);
        freed = freed.checked_add(gone)?;
        let term = gone
            .checked_mul(u128::from(piece.sent))?
            .checked_mul(cached)?;
        savings = savings.checked_add(term)?;
    }
    let rest = u128::from(suffix).saturating_sub(freed);
    let delta = cache_write.saturating_sub(cached);
    let rewrite = rest.checked_mul(delta)?;
    let again = u128::from(total)
        .checked_mul(cached)?
        .checked_add(RELOAD_OUTPUT_TOKENS.checked_mul(output)?)?
        .checked_add((freed / count).checked_mul(cache_write)?)?;
    let savings = i128::try_from(savings).ok()?;
    let rewrite = i128::try_from(rewrite).ok()?;
    let again = i128::try_from(again).ok()?;
    Some(savings - rewrite - again)
}

fn offload_warm_piece(
    messages: &mut [ChatMessage],
    spill_dir: &std::path::Path,
    piece: &WarmPiece,
    stats: &mut PruningStats,
) -> bool {
    let Some(path) = spill_tool_body(spill_dir, &piece.body) else {
        return false;
    };
    let marker = warm_marker(&path);
    let before = crate::context::estimate_text_tokens(&piece.body);
    let after = crate::context::estimate_text_tokens(&marker);
    apply_tool_marker(messages, piece.index, marker, piece.success);
    stats.results += 1;
    stats.saved_tokens += before.saturating_sub(after);
    stats.added_tokens += after.saturating_sub(before);
    true
}

/// On a warm cached route, unload old tool bodies when later cached reads beat
/// the one-time cost of rewriting the suffix. Canonical history is not this slice.
fn offload_warm_tool_bodies(
    messages: &mut [ChatMessage],
    spill_dir: &std::path::Path,
    provider: &str,
    model: &str,
) -> PruningStats {
    let scope = conversation_scope(messages, provider, model);
    let mut stats = PruningStats::default();
    let sticky_pieces = warm_unloadable_pieces(messages, spill_dir);
    for piece in &sticky_pieces {
        if sticky_contains(&scope, &sticky_key(&piece.id, &piece.body))
            && offload_warm_piece(messages, spill_dir, piece, &mut stats)
        {
            remember_sticky(&scope, sticky_key(&piece.id, &piece.body));
        }
    }
    let pieces = warm_unloadable_pieces(messages, spill_dir);
    if pieces.is_empty() {
        return stats;
    }
    let prices = warm_cache_prices(provider, model);
    let total = request_tokens(messages);
    let mut best: Option<(i128, usize)> = None;
    for start in 0..pieces.len() {
        let suffix = suffix_tokens(messages, pieces[start].index);
        let Some(gain) = warm_cut_gain(&pieces[start..], suffix, total, prices) else {
            continue;
        };
        if gain <= 0 {
            continue;
        }
        match best {
            Some((best_gain, _)) if gain < best_gain => {}
            Some((best_gain, best_start)) if gain == best_gain && start < best_start => {}
            _ => best = Some((gain, start)),
        }
    }
    let Some((_, start)) = best else {
        return stats;
    };
    for piece in &pieces[start..] {
        if offload_warm_piece(messages, spill_dir, piece, &mut stats) {
            remember_sticky(&scope, sticky_key(&piece.id, &piece.body));
        }
    }
    stats
}

/// A graph worker has one human turn, so ordinary multi-turn age pruning cannot
/// retire its reads. Project only already-seen, successful read-only results;
/// keep the newest complete batch exact, including private source receipts.
pub(crate) fn project_graph_worker(
    canonical: &[ChatMessage],
    messages: &mut [ChatMessage],
    tools: &[crate::agent::client::ToolDef],
    remaining_tokens: u64,
    remaining_requests: u32,
) -> PruningStats {
    let enabled = !policy().read().unwrap_or_else(|p| p.into_inner()).disabled;
    project_worker(
        canonical,
        messages,
        tools,
        remaining_tokens,
        remaining_requests,
        enabled,
    )
}

fn project_worker(
    canonical: &[ChatMessage],
    messages: &mut [ChatMessage],
    tools: &[crate::agent::client::ToolDef],
    remaining_tokens: u64,
    remaining_requests: u32,
    enabled: bool,
) -> PruningStats {
    if !enabled {
        return PruningStats::default();
    }
    let target = remaining_tokens / u64::from(remaining_requests.max(1));
    let mut estimate = estimate_worker_request(messages, tools);
    let calls = paired(messages);
    let protected_bases = crate::context_observation::retained_basis_indices(canonical, messages);
    let incomplete = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message.tool_calls.as_ref().is_some_and(|batch| {
                batch
                    .iter()
                    .any(|call| !calls.contains_key(call.id.as_str()))
            })
        })
        .map(|(index, _)| index)
        .collect::<HashSet<_>>();
    let latest_batch = calls.values().map(|(_, index)| *index).max();
    let mut replacements = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if estimate <= target {
            break;
        }
        if protected_bases.contains(&index)
            || message.role != "tool"
            || !message.content.is_prunable_tool_result()
            || message.content.tool_result_success() != Some(true)
        {
            continue;
        }
        let Some((call, batch)) = message.tool_call_id.as_deref().and_then(|id| calls.get(id))
        else {
            continue;
        };
        if Some(*batch) == latest_batch
            || incomplete.contains(batch)
            || !matches!(
                call.function.name.as_str(),
                "read_file" | "list_dir" | "search_files" | "glob"
            )
            || !qualified_result(&call.function.name, &call.function.arguments, true)
        {
            continue;
        }
        let Some(text) = message.content.as_str() else {
            continue;
        };
        let safe_id = call
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .take(128)
            .collect::<String>();
        // No source bytes or receipt are sliced/relabelled. The unchanged call
        // arguments retain the read/search location; canonical results remain
        // in the worker's local history, subject to its existing output limits.
        let marker = format!("[Earlier successful {} result from call {} omitted from this request to fit the shared graph token budget. Full result remains in this worker's local history. Use the original call arguments to repeat a narrow read/search if needed.]", call.function.name, safe_id);
        let before = crate::context::estimate_text_tokens(text);
        let after = crate::context::estimate_text_tokens(&marker);
        if before > after {
            estimate = estimate.saturating_sub(before - after);
            replacements.push((index, marker, before - after));
        }
    }
    let mut stats = PruningStats::default();
    for (index, marker, saved) in replacements {
        messages[index].content = crate::image_content::ModelContent::context_marker(marker)
            .with_tool_result_status(true);
        stats.results += 1;
        stats.saved_tokens += saved;
    }
    stats
}

pub(crate) fn estimate_worker_request(
    messages: &[ChatMessage],
    tools: &[crate::agent::client::ToolDef],
) -> u64 {
    messages.iter().fold(
        crate::context::estimate_serialized_tokens(&tools),
        |total, message| {
            total
                .saturating_add(8)
                .saturating_add(
                    message
                        .content
                        .as_str()
                        .map_or(0, crate::context::estimate_text_tokens),
                )
                .saturating_add(
                    message
                        .tool_calls
                        .as_ref()
                        .map_or(0, crate::context::estimate_serialized_tokens),
                )
        },
    )
}

/// Eligibility is host provenance, never inferred from tool-output strings.
pub fn qualified(call: &ToolCall) -> bool {
    qualified_result(
        &call.name,
        &call.arguments,
        call.status == ToolStatus::Done && call.output.is_some(),
    )
}
pub fn qualified_result(name: &str, arguments: &str, success: bool) -> bool {
    success
        && matches!(
            name,
            "read_file"
                | "list_dir"
                | "search_files"
                | "glob"
                | "run_command"
                | "git_status"
                | "git_diff"
                | "git_log"
                | "lsp_definition"
                | "lsp_references"
                | "lsp_hover"
                | "lsp_implementation"
                | "lsp_call_hierarchy"
        )
        && !arguments.to_ascii_lowercase().contains("skill.md")
        && !arguments.contains("skills/")
}

fn paired(messages: &[ChatMessage]) -> HashMap<&str, (&ToolCallMsg, usize)> {
    let mut calls = HashMap::new();
    let mut invalid = HashSet::new();
    let mut completed = HashSet::new();
    for (index, message) in messages.iter().enumerate() {
        if let Some(batch) = &message.tool_calls {
            for call in batch {
                if calls.insert(call.id.as_str(), (call, index)).is_some() {
                    invalid.insert(call.id.as_str());
                }
            }
        }
        if let Some(id) = message.tool_call_id.as_deref() {
            if !completed.insert(id) || !calls.contains_key(id) {
                invalid.insert(id);
            }
        }
    }
    calls.retain(|id, _| completed.contains(id) && !invalid.contains(id));
    calls
}

pub fn project(messages: &mut [ChatMessage], enabled: bool, capacity: Option<u64>) -> PruningStats {
    if !enabled {
        return PruningStats::default();
    }
    let mut evidence = crate::context_observation::project_deferred(messages, SEMANTIC_EVIDENCE);
    let keep_from = messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, m)| m.role == "user" && m.content.tool_result_success().is_none())
        .nth(1)
        .map_or(0, |(i, _)| i);
    let protected = capacity.map_or(40_000, |n| (n / 4).min(40_000));
    let minimum = capacity.map_or(20_000, |n| (n / 10).clamp(1, 20_000));
    let calls = paired(messages);
    // A partially completed tool batch is protected in its entirety.
    let incomplete_batches = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m.tool_calls.as_ref().is_some_and(|batch| {
                batch
                    .iter()
                    .any(|call| !calls.contains_key(call.id.as_str()))
            })
        })
        .map(|(i, _)| i)
        .collect::<HashSet<_>>();
    let mut candidates = Vec::new();
    let mut retained = 0_u64;
    let mut savings = 0_u64;
    for (index, message) in messages.iter().enumerate().rev() {
        if message.role != "tool" {
            continue;
        }
        let Some(text) = message.content.as_str() else {
            continue;
        };
        let tokens = crate::context::estimate_text_tokens(text);
        let protected_by_budget = retained < protected;
        retained = retained.saturating_add(tokens);
        if index >= keep_from
            || protected_by_budget
            || evidence.frozen(index)
            || !message.content.is_prunable_tool_result()
        {
            continue;
        }
        let Some(id) = message.tool_call_id.as_deref() else {
            continue;
        };
        let Some((call, batch_index)) = calls.get(id) else {
            continue;
        };
        if incomplete_batches.contains(batch_index) {
            continue;
        }
        let safe_id = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .take(128)
            .collect::<String>();
        let marker = format!(
            "[Earlier result of {} call {} omitted from this request. Full output remains in canonical session history; use session_search/session recall, or repeat the read if unavailable.]",
            call.function.name, safe_id
        );
        let saved = tokens.saturating_sub(crate::context::estimate_text_tokens(&marker));
        if saved > 0 {
            savings = savings.saturating_add(saved);
            candidates.push((index, marker));
        }
    }
    if savings < minimum {
        return evidence.finish(messages);
    }
    let mut legacy = PruningStats::default();
    for (index, marker) in candidates {
        if !evidence.age(index) {
            legacy.results += 1;
            let before = crate::context::estimate_text_tokens(
                messages[index].content.as_str().unwrap_or_default(),
            );
            let after = crate::context::estimate_text_tokens(&marker);
            legacy.saved_tokens += before.saturating_sub(after);
            legacy.added_tokens += after.saturating_sub(before);
        }
        messages[index].content = crate::image_content::ModelContent::context_marker(marker);
    }
    let mut stats = evidence.finish(messages);
    stats.results += legacy.results;
    stats.saved_tokens += legacy.saved_tokens;
    stats.added_tokens += legacy.added_tokens;
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::client::FunctionCall;
    fn history() -> Vec<ChatMessage> {
        let mut messages = Vec::new();
        for i in 0..5 {
            messages.push(ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text(format!("turn {i}")),
                tool_calls: None,
                tool_call_id: None,
                response_items: vec![],
            });
            messages.push(ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text(""),
                tool_calls: Some(vec![ToolCallMsg {
                    id: format!("call{i}"),
                    call_type: "function".into(),
                    function: FunctionCall {
                        arguments_retrieved_spans: Vec::new(),
                        name: "read_file".into(),
                        arguments: "{}".into(),
                    },
                }]),
                tool_call_id: None,
                response_items: vec![],
            });
            messages.push(ChatMessage {
                role: "tool".into(),
                content: crate::image_content::ModelContent::text("evidence ".repeat(3000))
                    .with_prunable_tool_result(true),
                tool_calls: None,
                tool_call_id: Some(format!("call{i}")),
                response_items: vec![],
            });
        }
        messages
    }

    #[test]
    fn graph_worker_ages_seen_reads_within_one_turn_without_changing_originals() {
        let mut original = history();
        let mut human_seen = false;
        original.retain(|message| {
            if message.role != "user" {
                return true;
            }
            let keep = !human_seen;
            human_seen = true;
            keep
        });
        for message in &mut original {
            if message.role == "tool" {
                message.content = message
                    .content
                    .clone()
                    .with_tool_result_status(true)
                    .with_source_receipt(Some("source-receipt-must-stay-exact".into()));
            }
        }
        let canonical = serde_json::to_vec(&original).unwrap();
        let mut ordinary = original.clone();
        assert_eq!(project(&mut ordinary, true, Some(8_000)).results, 0);
        let mut projected = original.clone();
        let stats = project_worker(&original, &mut projected, &[], 100_000, 24, true);
        assert!(stats.results >= 3);
        assert!(stats.saved_tokens > 10_000);
        assert_eq!(serde_json::to_vec(&original).unwrap(), canonical);
        assert_eq!(
            projected.last().unwrap().content,
            original.last().unwrap().content
        );
        assert_eq!(
            projected.last().unwrap().content.source_receipt(),
            Some("source-receipt-must-stay-exact".into())
        );
        for (before, after) in original.iter().zip(&projected) {
            assert_eq!(before.tool_call_id, after.tool_call_id);
            assert_eq!(
                serde_json::to_vec(&before.tool_calls).unwrap(),
                serde_json::to_vec(&after.tool_calls).unwrap()
            );
            if after.content.is_context_marker() {
                assert!(after
                    .content
                    .as_str()
                    .unwrap()
                    .contains("original call arguments"));
                assert!(after.content.source_receipt().is_none());
            }
        }
        let mut disabled = original.clone();
        assert_eq!(
            project_worker(&original, &mut disabled, &[], 100_000, 24, false).results,
            0
        );
        assert_eq!(serde_json::to_vec(&disabled).unwrap(), canonical);
    }

    #[test]
    fn graph_worker_protects_errors_skills_commands_and_incomplete_batches() {
        let mut messages = history();
        messages[2].content = messages[2].content.clone().with_tool_result_status(false);
        messages[4].tool_calls.as_mut().unwrap()[0]
            .function
            .arguments = r#"{"path":"skills/example/SKILL.md"}"#.into();
        messages[5].content = messages[5].content.clone().with_tool_result_status(true);
        messages[7].tool_calls.as_mut().unwrap()[0].function.name = "run_command".into();
        messages[8].content = messages[8].content.clone().with_tool_result_status(true);
        let mut pending = messages[10].tool_calls.as_ref().unwrap()[0].clone();
        pending.id = "pending-batch-call".into();
        messages[10].tool_calls.as_mut().unwrap().push(pending);
        messages[11].content = messages[11].content.clone().with_tool_result_status(true);
        messages[14].content = messages[14].content.clone().with_tool_result_status(true);
        let before = serde_json::to_vec(&messages).unwrap();
        let canonical = messages.clone();
        assert_eq!(
            project_worker(&canonical, &mut messages, &[], 100, 24, true).results,
            0
        );
        assert_eq!(serde_json::to_vec(&messages).unwrap(), before);
    }
    #[test]
    fn graph_worker_retains_authenticated_duplicate_basis() {
        let mut canonical = history()[..3].to_vec();
        let attach = |message: &mut ChatMessage| {
            let text = message.content.as_str().unwrap().to_owned();
            message.content = message
                .content
                .clone()
                .with_tool_result_status(true)
                .with_context_observation(crate::context_observation::capture_host(
                    "read_file",
                    "{}",
                    &text,
                    true,
                    "/workspace",
                    &["file.txt".into()],
                    Some(&"a".repeat(64)),
                ));
        };
        attach(&mut canonical[2]);
        let mut first = canonical.clone();
        project(&mut first, true, Some(8_000));
        let mut next = canonical[1..3].to_vec();
        next[0].tool_calls.as_mut().unwrap()[0].id = "duplicate".into();
        next[1].tool_call_id = Some("duplicate".into());
        attach(&mut next[1]);
        canonical.extend(next);
        let mut projected = canonical.clone();
        project(&mut projected, true, Some(8_000));
        assert!(projected[4].content.is_context_marker());
        assert!(
            crate::context_observation::retained_basis_indices(&canonical, &projected).contains(&2)
        );
        project_worker(&canonical, &mut projected, &[], 100, 24, true);
        assert_eq!(projected[2].content.as_str(), canonical[2].content.as_str());
        assert!(projected[4]
            .content
            .as_str()
            .unwrap()
            .contains("retained call call0"));
    }

    #[test]
    fn orc290_prunes_old_results_preserves_pairing_recent_turns_and_original() {
        let original = history();
        let bytes = serde_json::to_vec(&original).unwrap();
        let mut projected = original.clone();
        let stats = project(&mut projected, true, Some(8000));
        assert!(stats.results >= 2);
        assert!(stats.saved_tokens > 800);
        assert_eq!(serde_json::to_vec(&original).unwrap(), bytes);
        assert_eq!(
            serde_json::to_vec(&projected[9..]).unwrap(),
            serde_json::to_vec(&original[9..]).unwrap()
        );
        for (before, after) in original.iter().zip(&projected) {
            assert_eq!(before.tool_call_id, after.tool_call_id);
            assert_eq!(
                serde_json::to_value(&before.tool_calls).unwrap(),
                serde_json::to_value(&after.tool_calls).unwrap()
            );
        }
        assert_eq!(
            project(&mut projected.clone(), true, Some(8000)),
            PruningStats::default()
        );
    }
    #[test]
    fn orc290_protects_unknown_disabled_small_and_incomplete() {
        let mut messages = history();
        for message in &mut messages {
            message.content =
                crate::image_content::ModelContent::text(message.content.as_str().unwrap());
        }
        assert_eq!(
            project(&mut messages, true, Some(8000)),
            PruningStats::default()
        );
        assert_eq!(
            project(&mut history(), false, Some(8000)),
            PruningStats::default()
        );
        let mut small = history();
        for message in &mut small {
            if message.role == "tool" {
                message.content = crate::image_content::ModelContent::text("small")
                    .with_prunable_tool_result(true);
            }
        }
        assert_eq!(
            project(&mut small, true, Some(8000)),
            PruningStats::default()
        );
        let mut incomplete = history();
        let call = incomplete[1].tool_calls.as_ref().unwrap()[0].clone();
        incomplete[1]
            .tool_calls
            .as_mut()
            .unwrap()
            .push(ToolCallMsg {
                id: "missing".into(),
                ..call
            });
        project(&mut incomplete, true, Some(8000));
        assert!(incomplete[2]
            .content
            .as_str()
            .unwrap()
            .starts_with("evidence"));
    }
    #[test]
    fn orc290_qualification_requires_known_success_and_protects_skills() {
        let mut call = ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "c".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
            status: ToolStatus::Done,
            output: Some("text".into()),
            started_at: None,
        };
        assert!(qualified(&call));
        call.status = ToolStatus::Error;
        assert!(!qualified(&call));
        call.status = ToolStatus::Done;
        call.name = "mcp__private".into();
        assert!(!qualified(&call));
        call.name = "read_file".into();
        call.arguments = "SKILL.md".into();
        assert!(!qualified(&call));
    }
    #[test]
    fn orc290_recent_budget_keeps_the_whole_crossing_result() {
        let mut messages = history();
        for index in [11, 14] {
            messages[index].content = crate::image_content::ModelContent::text("x".repeat(400))
                .with_prunable_tool_result(true);
        }
        let original = messages[8].content.as_str().unwrap().to_owned();
        let stats = project(&mut messages, true, Some(4000));
        assert!(stats.results > 0);
        assert_eq!(messages[8].content.as_str(), Some(original.as_str()));
    }
    #[test]
    fn orc290_savings_threshold_admits_exact_boundary() {
        let mut original = history();
        original[2].content = crate::image_content::ModelContent::text("x".repeat(4000))
            .with_prunable_tool_result(true);
        for index in [5, 8] {
            original[index].content =
                crate::image_content::ModelContent::text(original[index].content.as_str().unwrap());
        }
        let savings = project(&mut original.clone(), true, Some(100)).saved_tokens;
        assert!(savings > 0);
        assert_eq!(
            project(&mut original.clone(), true, Some(savings * 10)).results,
            1
        );
        assert_eq!(
            project(&mut original.clone(), true, Some(savings * 10 + 10)),
            PruningStats::default()
        );
    }
    #[test]
    fn orc290_projection_avoids_an_otherwise_required_checkpoint() {
        let original = history();
        let mut projected = original.clone();
        let estimate = |messages: &[ChatMessage]| {
            messages
                .iter()
                .map(|m| {
                    m.content
                        .as_str()
                        .map(crate::context::estimate_text_tokens)
                        .unwrap_or(0)
                })
                .sum::<u64>()
        };
        let before = estimate(&original);
        let threshold = crate::context::automatic_threshold(Some(40_000), None).unwrap();
        let stats = project(&mut projected, true, Some(40_000));
        assert!(before > threshold);
        assert!(estimate(&projected) < threshold);
        assert!(stats.saved_tokens >= 4_000);
        // Canonical retrieval by original call ID still returns the full evidence.
        assert_eq!(
            original
                .iter()
                .find(|m| m.tool_call_id.as_deref() == Some("call0"))
                .unwrap()
                .content
                .as_str()
                .unwrap(),
            "evidence ".repeat(3000)
        );
    }

    fn tool_turn(id: &str, body: &str) -> Vec<ChatMessage> {
        vec![
            ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text("turn"),
                tool_calls: None,
                tool_call_id: None,
                response_items: vec![],
            },
            ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text(""),
                tool_calls: Some(vec![ToolCallMsg {
                    id: id.into(),
                    call_type: "function".into(),
                    function: FunctionCall {
                        arguments_retrieved_spans: Vec::new(),
                        name: "read_file".into(),
                        arguments: "{}".into(),
                    },
                }]),
                tool_call_id: None,
                response_items: vec![],
            },
            ChatMessage {
                role: "tool".into(),
                content: crate::image_content::ModelContent::text(body)
                    .with_prunable_tool_result(true)
                    .with_tool_result_status(true),
                tool_calls: None,
                tool_call_id: Some(id.into()),
                response_items: vec![],
            },
        ]
    }

    #[test]
    fn cold_request_drops_saved_tool_bodies_and_a_warm_prefix_stays() {
        let large = "evidence ".repeat(200);
        assert!(large.len() >= 1024);
        let mut messages = Vec::new();
        messages.extend(tool_turn("old", &large));
        messages.extend(tool_turn("small", "short"));
        messages.extend(tool_turn("latest", &large));
        let original: Vec<_> = messages
            .iter()
            .map(|message| message.content.as_str().unwrap().to_string())
            .collect();
        let dir = std::env::temp_dir().join(format!("ca-cold-tool-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut warm = messages.clone();
        assert_eq!(offload_cold_tool_bodies(&mut warm, &dir, false).results, 0);
        let warm_text: Vec<_> = warm
            .iter()
            .map(|message| message.content.as_str().unwrap().to_string())
            .collect();
        assert_eq!(warm_text, original);

        let stats = offload_cold_tool_bodies(&mut messages, &dir, true);
        assert_eq!(stats.results, 1);
        let old = messages
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("old"))
            .unwrap()
            .content
            .as_str()
            .unwrap();
        assert!(old.contains("saved at"));
        assert!(old.contains(&dir.display().to_string()));
        let saved = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), large);
        std::fs::write(&saved, "already written").unwrap();
        let mut again = Vec::new();
        again.extend(tool_turn("old", &large));
        again.extend(tool_turn("latest", &large));
        offload_cold_tool_bodies(&mut again, &dir, true);
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "already written");
        assert_eq!(
            messages
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some("small"))
                .unwrap()
                .content
                .as_str()
                .unwrap(),
            "short"
        );
        assert_eq!(
            messages
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some("latest"))
                .unwrap()
                .content
                .as_str()
                .unwrap(),
            large
        );
        let mut unknown = tool_turn("only", &large);
        let before = unknown[2].content.as_str().unwrap().to_string();
        project_request(
            &mut unknown,
            RequestKind::MainTurn,
            "unknown-provider",
            "unknown-model",
        );
        assert_eq!(unknown[2].content.as_str().unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn named_tool_turn(
        id: &str,
        name: &str,
        arguments: &str,
        body: &str,
        success: bool,
    ) -> Vec<ChatMessage> {
        vec![
            ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text("turn"),
                tool_calls: None,
                tool_call_id: None,
                response_items: vec![],
            },
            ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text(""),
                tool_calls: Some(vec![ToolCallMsg {
                    id: id.into(),
                    call_type: "function".into(),
                    function: FunctionCall {
                        arguments_retrieved_spans: Vec::new(),
                        name: name.into(),
                        arguments: arguments.into(),
                    },
                }]),
                tool_call_id: None,
                response_items: vec![],
            },
            ChatMessage {
                role: "tool".into(),
                content: crate::image_content::ModelContent::text(body)
                    .with_prunable_tool_result(true)
                    .with_tool_result_status(success),
                tool_calls: None,
                tool_call_id: Some(id.into()),
                response_items: vec![],
            },
        ]
    }

    fn noisy_listing() -> String {
        "src/main.rs\nnode_modules/pkg/index.js\nnode_modules/pkg/dep.js\nsrc/lib.rs\n".into()
    }

    struct RestorePolicy;
    impl Drop for RestorePolicy {
        fn drop(&mut self) {
            install(&CaConfig::default());
        }
    }

    #[test]
    fn tool_noise_request_copy_reduces_old_results_and_keeps_latest_batch() {
        let _restore = RestorePolicy;
        install(&CaConfig::default());
        let noisy = noisy_listing();
        let mut messages = Vec::new();
        messages.extend(named_tool_turn("old", "search_files", "{}", &noisy, true));
        messages.extend(named_tool_turn(
            "mcp-old",
            "mcp__fs__list",
            "{}",
            &noisy,
            true,
        ));
        messages.extend(named_tool_turn(
            "latest",
            "search_files",
            "{}",
            &noisy,
            true,
        ));
        let canonical = messages.clone();
        let stats = project_request(
            &mut messages,
            RequestKind::MainTurn,
            "unknown-provider",
            "unknown-model",
        );
        assert!(stats.results >= 2);
        let old = messages
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("old"))
            .unwrap()
            .content
            .as_str()
            .unwrap();
        assert!(old.contains("[noise omitted: 2 lines under node_modules/]"));
        assert!(old.contains("src/main.rs"));
        let mcp = messages
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("mcp-old"))
            .unwrap()
            .content
            .as_str()
            .unwrap();
        assert!(mcp.contains("[noise omitted: 2 lines under node_modules/]"));
        let latest = messages
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("latest"))
            .unwrap()
            .content
            .as_str()
            .unwrap();
        assert_eq!(latest, noisy);
        assert_eq!(
            canonical
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some("old"))
                .unwrap()
                .content
                .as_str()
                .unwrap(),
            noisy
        );
        for (before, after) in canonical.iter().zip(&messages) {
            assert_eq!(before.tool_call_id, after.tool_call_id);
            assert_eq!(
                serde_json::to_value(&before.tool_calls).unwrap(),
                serde_json::to_value(&after.tool_calls).unwrap()
            );
        }
    }

    #[test]
    fn tool_noise_protects_errors_skills_withheld_and_canonical_expansion() {
        let _restore = RestorePolicy;
        install(&CaConfig::default());
        let noisy = noisy_listing();
        let withheld = crate::provider_filter::withheld_message(
            &crate::agent::stream::ProviderError::Protocol("scan".into()),
        );
        let mut messages = Vec::new();
        messages.extend(named_tool_turn("err", "run_command", "{}", &noisy, false));
        messages.extend(named_tool_turn(
            "skill",
            "read_file",
            r#"{"path":"skills/demo/SKILL.md"}"#,
            &noisy,
            true,
        ));
        messages.extend(named_tool_turn(
            "withheld",
            "mcp__secret__read",
            "{}",
            &withheld,
            true,
        ));
        messages.extend(named_tool_turn("latest", "read_file", "{}", "ok", true));
        let canonical_output = noisy.clone();
        project_request(
            &mut messages,
            RequestKind::ToolContinuation,
            "unknown-provider",
            "unknown-model",
        );
        for id in ["err", "skill", "withheld"] {
            let text = messages
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some(id))
                .unwrap()
                .content
                .as_str()
                .unwrap();
            if id == "withheld" {
                assert_eq!(text, withheld);
            } else {
                assert_eq!(text, noisy);
            }
        }
        let stored = ToolCall {
            observation: None,
            output_source: None,
            arguments_retrieved_spans: Vec::new(),
            id: "err".into(),
            name: "run_command".into(),
            arguments: "{}".into(),
            status: ToolStatus::Error,
            output: Some(canonical_output.clone()),
            started_at: None,
        };
        assert_eq!(stored.output.as_deref(), Some(canonical_output.as_str()));
        let expanded = crate::tui::output_layout::layout_tool_output(
            stored.output.as_deref().unwrap(),
            80,
            true,
        );
        assert!(expanded
            .rows
            .iter()
            .any(|row| row.text.contains("node_modules/pkg/index.js")));
        assert_eq!(expanded.omitted_source_lines, 0);
    }

    #[test]
    fn tool_noise_knob_off_keeps_the_request_identical() {
        let _restore = RestorePolicy;
        let noisy = noisy_listing();
        let mut messages = Vec::new();
        messages.extend(named_tool_turn("old", "glob", "{}", &noisy, true));
        messages.extend(named_tool_turn(
            "latest",
            "glob",
            "{}",
            "src/main.rs\n",
            true,
        ));
        let mut enabled = messages.clone();
        install(&CaConfig::default());
        project_request(
            &mut enabled,
            RequestKind::MainTurn,
            "unknown-provider",
            "unknown-model",
        );
        assert_ne!(
            enabled
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some("old"))
                .unwrap()
                .content
                .as_str()
                .unwrap(),
            noisy
        );
        let mut config = CaConfig::default();
        config.context.tool_noise_reduction = false;
        install(&config);
        let mut disabled = messages.clone();
        project_request(
            &mut disabled,
            RequestKind::MainTurn,
            "unknown-provider",
            "unknown-model",
        );
        assert_eq!(
            serde_json::to_vec(&disabled).unwrap(),
            serde_json::to_vec(&messages).unwrap()
        );
        let parsed: CaConfig = toml::from_str("[context]\ntool_noise_reduction = false\n").unwrap();
        assert!(!parsed.context.tool_noise_reduction);
        assert!(CaConfig::default().context.tool_noise_reduction);
    }

    fn warm_prices(cached: &str, write: &str, output: &str) -> crate::prompt_cache_warm::WarmRates {
        crate::prompt_cache_warm::WarmRates {
            read_per_million_usd: cached.parse().unwrap(),
            rewrite_per_million_usd: write.parse().unwrap(),
            input_per_million_usd: write.parse().unwrap(),
            output_per_million_usd: output.parse().unwrap(),
        }
    }

    fn arm_warm_route(
        provider: &str,
        model: &str,
        rates: Option<crate::prompt_cache_warm::WarmRates>,
    ) {
        crate::prompt_cache_warm::install_route_for_test(
            &format!("{provider}/{model}"),
            3_600,
            rates,
        );
        crate::prompt_cache_warm::note_usage(&format!("{provider}/{model}"), 4_000, 5_000);
        assert_eq!(
            crate::prompt_cache_warm::temperature(provider, model),
            crate::prompt_cache_warm::Temperature::Warm
        );
    }

    fn warm_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    struct WarmTestGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        _restore: RestorePolicy,
    }

    fn isolate_pruning() -> WarmTestGuard {
        let lock = warm_test_lock();
        let mut config = CaConfig::default();
        config.context.tool_noise_reduction = false;
        install(&config);
        clear_warm_offload_state();
        WarmTestGuard {
            _lock: lock,
            _restore: RestorePolicy,
        }
    }

    fn tool_text<'a>(messages: &'a [ChatMessage], id: &str) -> &'a str {
        messages
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some(id))
            .unwrap()
            .content
            .as_str()
            .unwrap()
    }

    fn assistant_text(text: &str) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: crate::image_content::ModelContent::text(text),
            tool_calls: None,
            tool_call_id: None,
            response_items: vec![],
        }
    }

    fn warm_conversation(
        first_user: &str,
        old_id: &str,
        old_name: &str,
        old_args: &str,
        old_body: &str,
        old_success: bool,
        extra_assistants: usize,
        suffix: &str,
    ) -> Vec<ChatMessage> {
        let mut messages = Vec::new();
        messages.push(ChatMessage {
            role: "user".into(),
            content: crate::image_content::ModelContent::text(first_user),
            tool_calls: None,
            tool_call_id: None,
            response_items: vec![],
        });
        messages.extend(
            named_tool_turn(old_id, old_name, old_args, old_body, old_success)
                .into_iter()
                .skip(1),
        );
        for i in 0..extra_assistants {
            messages.push(assistant_text(&format!("carry {i}")));
        }
        messages.push(assistant_text(suffix));
        messages.extend(named_tool_turn("mid", "read_file", "{}", "mid-body", true));
        messages.extend(named_tool_turn(
            "latest",
            "read_file",
            "{}",
            "latest-body",
            true,
        ));
        messages
    }

    fn spilled_body(body: &str) -> String {
        let digest = format!("{:x}", sha2::Sha256::digest(body.as_bytes()));
        let path = cold_spill_dir().join(format!("{digest}.txt"));
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn warm_route_offloads_a_large_old_result_carried_many_times() {
        let _restore = isolate_pruning();
        arm_warm_route(
            "warm-offload",
            "many-sends",
            Some(warm_prices("0.10", "1.25", "5")),
        );
        let large = format!("warm-many-{} ", std::process::id()).repeat(400);
        assert!(large.len() >= 1024);
        let mut messages = warm_conversation(
            "warm many sends",
            "old",
            "read_file",
            "{}",
            &large,
            true,
            24,
            "short suffix",
        );
        let canonical = messages.clone();
        let stats = project_request(
            &mut messages,
            RequestKind::MainTurn,
            "warm-offload",
            "many-sends",
        );
        assert!(stats.results >= 1);
        let marker = tool_text(&messages, "old");
        assert!(marker.contains("saved at"));
        assert!(marker.contains("warm cached request"));
        assert_eq!(spilled_body(&large), large);
        assert_eq!(tool_text(&canonical, "old"), large);
        assert_eq!(tool_text(&messages, "latest"), "latest-body");
        assert_eq!(
            messages
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some("old"))
                .unwrap()
                .content
                .tool_result_success(),
            Some(true)
        );
        for (before, after) in canonical.iter().zip(&messages) {
            assert_eq!(before.tool_call_id, after.tool_call_id);
            assert_eq!(
                serde_json::to_value(&before.tool_calls).unwrap(),
                serde_json::to_value(&after.tool_calls).unwrap()
            );
        }
    }

    #[test]
    fn warm_route_keeps_a_large_result_with_few_sends() {
        let _restore = isolate_pruning();
        arm_warm_route(
            "warm-offload",
            "few-sends",
            Some(warm_prices("0.10", "1.25", "5")),
        );
        let large = format!("warm-few-{} ", std::process::id()).repeat(400);
        let mut messages = warm_conversation(
            "warm few sends",
            "old",
            "read_file",
            "{}",
            &large,
            true,
            0,
            "short suffix",
        );
        project_request(
            &mut messages,
            RequestKind::MainTurn,
            "warm-offload",
            "few-sends",
        );
        assert_eq!(tool_text(&messages, "old"), large);
    }

    #[test]
    fn warm_route_keeps_a_small_result_before_a_long_suffix() {
        let _restore = isolate_pruning();
        arm_warm_route(
            "warm-offload",
            "long-suffix",
            Some(warm_prices("0.10", "1.25", "5")),
        );
        let small = format!("warm-small-{} ", std::process::id()).repeat(80);
        assert!(small.len() >= 1024);
        let suffix = "long suffix token ".repeat(4_000);
        let mut messages = warm_conversation(
            "warm long suffix",
            "old",
            "read_file",
            "{}",
            &small,
            true,
            24,
            &suffix,
        );
        project_request(
            &mut messages,
            RequestKind::MainTurn,
            "warm-offload",
            "long-suffix",
        );
        assert_eq!(tool_text(&messages, "old"), small);
    }

    #[test]
    fn unknown_temperature_and_disabled_pruning_skip_warm_offload() {
        let _restore = isolate_pruning();
        let large = format!("warm-unknown-{} ", std::process::id()).repeat(400);
        let mut unknown = warm_conversation(
            "unknown temperature",
            "old",
            "read_file",
            "{}",
            &large,
            true,
            24,
            "short suffix",
        );
        project_request(
            &mut unknown,
            RequestKind::MainTurn,
            "no-such-provider",
            "no-such-model",
        );
        assert_eq!(tool_text(&unknown, "old"), large);

        arm_warm_route(
            "warm-offload",
            "disabled",
            Some(warm_prices("0.10", "1.25", "5")),
        );
        let mut config = CaConfig::default();
        config.context_pruning.enabled = false;
        config.context.tool_noise_reduction = false;
        install(&config);
        let mut disabled = warm_conversation(
            "disabled pruning",
            "old",
            "read_file",
            "{}",
            &large,
            true,
            24,
            "short suffix",
        );
        project_request(
            &mut disabled,
            RequestKind::MainTurn,
            "warm-offload",
            "disabled",
        );
        assert_eq!(tool_text(&disabled, "old"), large);
    }

    #[test]
    fn unknown_prices_use_the_relative_fallback_on_a_warm_route() {
        let _restore = isolate_pruning();
        arm_warm_route("warm-offload", "unknown-prices", None);
        assert!(crate::prompt_cache_warm::cache_prices("warm-offload", "unknown-prices").is_none());
        let large = format!("warm-fallback-{} ", std::process::id()).repeat(400);
        let mut messages = warm_conversation(
            "unknown prices",
            "old",
            "read_file",
            "{}",
            &large,
            true,
            24,
            "short suffix",
        );
        project_request(
            &mut messages,
            RequestKind::MainTurn,
            "warm-offload",
            "unknown-prices",
        );
        assert!(tool_text(&messages, "old").contains("saved at"));
        assert_eq!(spilled_body(&large), large);
    }

    #[test]
    fn seeded_prices_apply_when_config_prices_are_absent() {
        let _restore = isolate_pruning();
        arm_warm_route("openai", "gpt-5.6-luna", None);
        assert!(crate::prompt_cache_warm::cache_prices("openai", "gpt-5.6-luna").is_none());
        let prices = warm_cache_prices("openai", "gpt-5.6-luna");
        assert_eq!(prices.cached_per_million_micros, 20_000);
        assert_eq!(prices.cache_write_per_million_micros, 250_000);
    }

    #[test]
    fn warm_offload_protects_latest_incomplete_failed_skill_secret_and_recent() {
        let _restore = isolate_pruning();
        arm_warm_route(
            "warm-offload",
            "protected",
            Some(warm_prices("0.10", "1.25", "5")),
        );
        let large = format!("warm-protect-{} ", std::process::id()).repeat(400);
        let withheld_body = format!("secret-shaped {}", "pad ".repeat(400));
        let recent_body = format!("warm-recent-{} ", std::process::id()).repeat(400);
        let mut messages = warm_conversation(
            "warm protections",
            "failed",
            "read_file",
            "{}",
            &large,
            false,
            8,
            "short suffix",
        );
        messages.extend(named_tool_turn(
            "skill",
            "read_file",
            r#"{"path":"skills/demo/SKILL.md"}"#,
            &large,
            true,
        ));
        messages.extend(named_tool_turn(
            "secret",
            "read_file",
            "{}",
            &withheld_body,
            true,
        ));
        let mut incomplete = named_tool_turn("partial", "read_file", "{}", &large, true);
        let pending = incomplete[1].tool_calls.as_ref().unwrap()[0].clone();
        incomplete[1]
            .tool_calls
            .as_mut()
            .unwrap()
            .push(ToolCallMsg {
                id: "missing".into(),
                ..pending
            });
        messages.extend(incomplete);
        messages.extend(named_tool_turn(
            "recent",
            "read_file",
            "{}",
            &recent_body,
            true,
        ));
        messages.extend(named_tool_turn("newest", "read_file", "{}", &large, true));
        project_request(
            &mut messages,
            RequestKind::MainTurn,
            "warm-offload",
            "protected",
        );
        assert_eq!(tool_text(&messages, "failed"), large);
        assert_eq!(tool_text(&messages, "skill"), large);
        assert_eq!(tool_text(&messages, "secret"), withheld_body);
        assert_eq!(tool_text(&messages, "partial"), large);
        assert_eq!(tool_text(&messages, "recent"), recent_body);
        assert_eq!(tool_text(&messages, "newest"), large);
    }

    #[test]
    fn warm_offload_is_sticky_and_leaves_canonical_input_unchanged() {
        let _restore = isolate_pruning();
        arm_warm_route(
            "warm-offload",
            "sticky",
            Some(warm_prices("0.10", "1.25", "5")),
        );
        let large = format!("warm-sticky-{} ", std::process::id()).repeat(400);
        let canonical = warm_conversation(
            "warm sticky",
            "old",
            "read_file",
            "{}",
            &large,
            true,
            24,
            "short suffix",
        );
        let before = serde_json::to_vec(&canonical).unwrap();
        let mut first = canonical.clone();
        project_request(&mut first, RequestKind::MainTurn, "warm-offload", "sticky");
        assert!(tool_text(&first, "old").contains("saved at"));
        let mut later = canonical.clone();
        later.push(assistant_text(&"grown suffix token ".repeat(4_000)));
        project_request(&mut later, RequestKind::MainTurn, "warm-offload", "sticky");
        assert!(tool_text(&later, "old").contains("saved at"));
        assert_eq!(serde_json::to_vec(&canonical).unwrap(), before);
        assert_eq!(tool_text(&canonical, "old"), large);
    }

    #[test]
    fn existing_cold_offload_still_runs_on_an_expired_route() {
        let _restore = isolate_pruning();
        crate::prompt_cache_warm::install_route_for_test(
            "cold-offload/expired",
            1,
            Some(warm_prices("0.10", "1.25", "5")),
        );
        crate::prompt_cache_warm::note_usage("cold-offload/expired", 4_000, 5_000);
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert_eq!(
            crate::prompt_cache_warm::temperature("cold-offload", "expired"),
            crate::prompt_cache_warm::Temperature::Cold
        );
        let large = format!("cold-still-{} ", std::process::id()).repeat(200);
        assert!(large.len() >= 1024);
        let mut messages = Vec::new();
        messages.extend(tool_turn("old", &large));
        messages.extend(tool_turn("latest", &large));
        project_request(
            &mut messages,
            RequestKind::MainTurn,
            "cold-offload",
            "expired",
        );
        assert!(tool_text(&messages, "old").contains("cache for this route had expired"));
        assert_eq!(tool_text(&messages, "latest"), large);
        assert_eq!(spilled_body(&large), large);
    }

    #[test]
    fn default_config_offloads_after_observed_cached_usage() {
        let _restore = isolate_pruning();
        crate::prompt_cache_warm::install(&CaConfig::default());
        let large = format!("warm-default-{} ", std::process::id()).repeat(400);
        assert!(large.len() >= 1024);
        let mut unused = warm_conversation(
            "default unused cache",
            "old",
            "read_file",
            "{}",
            &large,
            true,
            24,
            "short suffix",
        );
        project_request(
            &mut unused,
            RequestKind::MainTurn,
            "xai-oauth",
            "default-unused",
        );
        assert_eq!(tool_text(&unused, "old"), large);

        crate::prompt_cache_warm::note_usage("xai-oauth/default-observed", 4_000, 5_000);
        assert_eq!(
            crate::prompt_cache_warm::temperature("xai-oauth", "default-observed"),
            crate::prompt_cache_warm::Temperature::Unknown
        );
        assert_eq!(
            crate::prompt_cache_warm::decide(
                "xai-oauth/default-observed",
                crate::prompt_cache_warm::Pace::Human,
                false
            ),
            crate::prompt_cache_warm::Decision::Skip {
                reason: "unknown ttl"
            }
        );
        let mut observed = warm_conversation(
            "default observed cache",
            "old",
            "read_file",
            "{}",
            &large,
            true,
            24,
            "short suffix",
        );
        project_request(
            &mut observed,
            RequestKind::MainTurn,
            "xai-oauth",
            "default-observed",
        );
        assert!(tool_text(&observed, "old").contains("saved at"));
        assert_eq!(spilled_body(&large), large);
        assert_eq!(tool_text(&observed, "latest"), "latest-body");

        let mut config = CaConfig::default();
        config.context_pruning.enabled = false;
        config.context.tool_noise_reduction = false;
        install(&config);
        crate::prompt_cache_warm::note_usage("xai-oauth/default-disabled", 4_000, 5_000);
        let mut disabled = warm_conversation(
            "default disabled pruning",
            "old",
            "read_file",
            "{}",
            &large,
            true,
            24,
            "short suffix",
        );
        project_request(
            &mut disabled,
            RequestKind::MainTurn,
            "xai-oauth",
            "default-disabled",
        );
        assert_eq!(tool_text(&disabled, "old"), large);
        assert_eq!(crate::prompt_cache_warm::WARM_BUDGET, 3);
    }
}
