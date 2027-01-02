use crate::agent::client::{ChatMessage, OpenAiResponsesRequestOptions, ToolDef};
use crate::agent::stream::{
    FinishReason, ProviderError, ProviderEvent, ProviderResponseItem, ProviderResponseMetadata,
    ProviderStateSourceV1, UsageInfo,
};
use crate::config::{
    PromptCachePolicy, PromptCacheUsageFormat, ReasoningEffort, ReasoningRequestFormat,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// The provider wire protocol selected by one configured provider.
///
/// Only protocols with complete request, stream, usage, tool-continuation, and
/// safe-error adapters are accepted. Missing configuration intentionally keeps
/// the historical Chat Completions behavior.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    #[default]
    ChatCompletions,
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    AnthropicMessages,
    GoogleGenerateContent,
}

impl ProviderProtocol {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
            Self::GoogleGenerateContent => "google_generate_content",
        }
    }

    pub(crate) const fn adapter(self) -> ProviderAdapter {
        ProviderAdapter { protocol: self }
    }
}

impl std::fmt::Display for ProviderProtocol {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ProviderAdapter {
    protocol: ProviderProtocol,
}

pub(crate) struct AdapterRequest {
    pub path: String,
    pub body: Vec<u8>,
    pub diagnostics: Vec<String>,
    pub replay: crate::provider_replay::ReplayBindings,
}

#[derive(Clone)]
pub(crate) struct OpenAiPromptCacheRequest {
    policy: PromptCachePolicy,
    key: Option<String>,
    stable_prefix_messages: Option<usize>,
}

impl OpenAiPromptCacheRequest {
    pub(crate) fn new(policy: PromptCachePolicy, key: Option<String>) -> Self {
        Self {
            policy,
            key,
            stable_prefix_messages: None,
        }
    }

    pub(crate) fn with_stable_prefix_messages(mut self, messages: usize) -> Self {
        self.stable_prefix_messages = Some(messages);
        self
    }
}

impl ProviderAdapter {
    pub(crate) fn protocol(self) -> ProviderProtocol {
        self.protocol
    }

    pub(crate) fn prepare(
        self,
        request: &crate::request::PreparedModelRequest,
        source: &ProviderStateSourceV1,
        contract: Option<crate::provider_contract::FirstPartyContract>,
        responses_options: Option<&OpenAiResponsesRequestOptions>,
        prompt_cache: Option<&OpenAiPromptCacheRequest>,
    ) -> Result<AdapterRequest, ProviderError> {
        if let Some(history) = &request.imported_history {
            history
                .validate_route(&request.provider, self.protocol.label(), &request.model)
                .map_err(ProviderError::Protocol)?;
        }
        // Existing protocols require identity translation; keep their canonical history borrowed.
        for tool in &request.tools {
            let _ = crate::tool_schema::translate(
                &tool.function.name,
                &tool.function.parameters,
                crate::tool_schema::Profile::Identity,
                request.tool_schema_policy,
            )
            .map_err(ProviderError::Protocol)?;
        }
        match self.protocol {
            ProviderProtocol::GoogleGenerateContent => {
                let (body, diagnostics, parts, privacy_prefixes) =
                    crate::google_provider::body(request, source, request.tool_schema_policy)?;
                Ok(AdapterRequest {
                    path: crate::google_provider::model_path(&request.model)?,
                    body,
                    diagnostics,
                    replay: crate::provider_replay::ReplayBindings {
                        google_parts: parts,
                        google_privacy_prefixes: privacy_prefixes,
                        ..Default::default()
                    },
                })
            }
            ProviderProtocol::ChatCompletions => Ok(AdapterRequest {
                replay: Default::default(),
                diagnostics: Vec::new(),
                path: "chat/completions".into(),
                body: serialize_chat_completions(request, source, contract)?,
            }),
            ProviderProtocol::OpenAiResponses => {
                let native = openai_responses_request(
                    request,
                    source,
                    contract,
                    responses_options,
                    prompt_cache,
                )?;
                // Only Output variants have passed route and canonical-history
                // validation. Ordinary authored/fallback calls still filter.
                let responses_items = native
                    .input
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        matches!(item, OpenAiResponsesInputItem::Output(_)).then_some(index)
                    })
                    .collect();
                Ok(AdapterRequest {
                    replay: crate::provider_replay::ReplayBindings {
                        responses_items,
                        responses_privacy_prefixes: native.privacy_prefixes.clone(),
                        ..Default::default()
                    },
                    diagnostics: Vec::new(),
                    path: "responses".into(),
                    body: serde_json::to_vec(&native).map_err(|_| {
                        ProviderError::Protocol(
                            "could not serialize the prepared provider request".into(),
                        )
                    })?,
                })
            }
            ProviderProtocol::AnthropicMessages => {
                let native = anthropic_messages_request(request, Some(source))?;
                let diagnostics = if native.replay_invalidated {
                    vec!["Native thinking replay omitted: route, credentials, model, or request prefix changed.".into()]
                } else {
                    Vec::new()
                };
                Ok(AdapterRequest {
                    path: "messages".into(),
                    body: serde_json::to_vec(&native).map_err(|_| {
                        ProviderError::Protocol("native serialization failed".into())
                    })?,
                    diagnostics,
                    replay: crate::provider_replay::ReplayBindings {
                        messages: native.replay_bindings,
                        ..Default::default()
                    },
                })
            }
        }
    }

    pub(crate) fn apply_auth(
        self,
        request: reqwest::RequestBuilder,
        credential: &str,
    ) -> reqwest::RequestBuilder {
        match self.protocol {
            ProviderProtocol::GoogleGenerateContent if !credential.is_empty() => {
                request.header("x-goog-api-key", credential)
            }
            ProviderProtocol::GoogleGenerateContent => request,
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses
                if !credential.is_empty() =>
            {
                request.bearer_auth(credential)
            }
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => request,
            ProviderProtocol::AnthropicMessages if !credential.is_empty() => request
                .header("anthropic-version", "2023-06-01")
                .header("x-api-key", credential),
            ProviderProtocol::AnthropicMessages => {
                request.header("anthropic-version", "2023-06-01")
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn decoder(
        self,
        request: &crate::request::PreparedModelRequest,
        source: &ProviderStateSourceV1,
        contract: Option<crate::provider_contract::FirstPartyContract>,
        request_id_sha256: Option<String>,
    ) -> ProviderStreamDecoder {
        self.decoder_with_cache_usage(request, source, contract, request_id_sha256, None)
    }

    pub(crate) fn decoder_with_cache_usage(
        self,
        request: &crate::request::PreparedModelRequest,
        source: &ProviderStateSourceV1,
        contract: Option<crate::provider_contract::FirstPartyContract>,
        request_id_sha256: Option<String>,
        cache_usage_format: Option<PromptCacheUsageFormat>,
    ) -> ProviderStreamDecoder {
        match self.protocol {
            ProviderProtocol::GoogleGenerateContent => ProviderStreamDecoder::Google(
                crate::google_provider::Decoder::for_request(request, source.clone()),
            ),
            ProviderProtocol::ChatCompletions => ProviderStreamDecoder::ChatCompletions(
                ChatCompletionsDecoder::with_reasoning_provider_and_cache_usage(
                    chat_reasoning_field(request, contract),
                    contract
                        .is_some_and(|contract| contract.replays_chat_reasoning())
                        .then(|| source.clone()),
                    cache_usage_format,
                    contract.is_some_and(|contract| {
                        contract.family() == crate::provider_contract::FirstPartyProvider::DeepSeek
                    }),
                ),
            ),
            ProviderProtocol::OpenAiResponses => {
                let mut decoder = OpenAiResponsesDecoder::for_source_with_cache_usage(
                    source.clone(),
                    request_id_sha256,
                    cache_usage_format,
                );
                decoder.chatgpt_plan = contract.is_some_and(|contract| {
                    contract.family() == crate::provider_contract::FirstPartyProvider::OpenAiChatGpt
                });
                ProviderStreamDecoder::OpenAiResponses(decoder)
            }
            ProviderProtocol::AnthropicMessages => ProviderStreamDecoder::AnthropicMessages(
                AnthropicMessagesDecoder::for_request(cache_usage_format, request, source),
            ),
        }
    }
}

fn chat_reasoning_field(
    request: &crate::request::PreparedModelRequest,
    contract: Option<crate::provider_contract::FirstPartyContract>,
) -> Option<String> {
    if contract.is_some_and(|contract| contract.replays_chat_reasoning()) {
        Some("reasoning_content".into())
    } else {
        request.options.reasoning_stream_field.clone()
    }
}

pub(crate) enum ProviderStreamDecoder {
    Google(crate::google_provider::Decoder),
    ChatCompletions(ChatCompletionsDecoder),
    OpenAiResponses(OpenAiResponsesDecoder),
    AnthropicMessages(AnthropicMessagesDecoder),
}

impl ProviderStreamDecoder {
    pub(crate) fn bind_sent_prefix(&mut self, prefix: &crate::provider_replay::SentPrefix) {
        if let Self::OpenAiResponses(decoder) = self {
            if decoder.source.privacy_policy_digest.is_some() {
                decoder.privacy_prefix_sha256 = Some(prefix.0.clone());
            }
        }
        if let Self::Google(decoder) = self {
            decoder.bind_sent_prefix(&prefix.0);
        }
        if let Self::AnthropicMessages(decoder) = self {
            if let Some(capture) = &mut decoder.capture {
                capture.bind_sent_prefix(&prefix.0);
            }
        }
    }
}

const DEFAULT_SSE_EVENT_LIMIT: usize = 256 * 1024;
const MAX_CHAT_REASONING_BYTES: usize = 256 * 1024;
const MAX_RESPONSE_OUTPUT_ITEMS: usize = 16;
const MAX_RESPONSE_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_RESPONSE_OUTPUT_DEPTH: usize = 16;
const MAX_RESPONSE_OUTPUT_NODES: usize = 2_048;
const MAX_RESPONSE_OUTPUT_ID_BYTES: usize = 256;
const MAX_PROVIDER_REQUEST_ID_BYTES: usize = 256;

pub(crate) fn provider_request_id_sha256(
    headers: &reqwest::header::HeaderMap,
) -> Result<Option<String>, ProviderError> {
    let mut values = headers
        .get_all("x-request-id")
        .iter()
        .chain(headers.get_all("x-oai-request-id").iter());
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(ProviderError::Protocol(
            "provider returned duplicate request ID headers".into(),
        ));
    }
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_PROVIDER_REQUEST_ID_BYTES {
        return Err(ProviderError::Protocol(
            "provider request ID is invalid".into(),
        ));
    }
    let mut hasher = Sha256::new();
    hasher.update(b"ca-provider-x-request-id-v1\0");
    hasher.update(bytes);
    Ok(Some(format!("{:x}", hasher.finalize())))
}

pub(crate) struct ChatCompletionsDecoder {
    buffer: Vec<u8>,
    data_lines: Vec<Vec<u8>>,
    event_size: usize,
    event_limit: usize,
    reasoning_field: Option<String>,
    reasoning_source: Option<ProviderStateSourceV1>,
    reasoning_content: String,
    replayable_finish: bool,
    retain_final_reasoning: bool,
    reasoning_item_emitted: bool,
    cache_usage_format: Option<PromptCacheUsageFormat>,
}

impl ChatCompletionsDecoder {
    #[cfg(test)]
    pub(crate) fn with_reasoning_field(reasoning_field: Option<String>) -> Self {
        Self::with_reasoning_provider(reasoning_field, None)
    }

    #[cfg(test)]
    fn with_reasoning_provider(
        reasoning_field: Option<String>,
        reasoning_source: Option<ProviderStateSourceV1>,
    ) -> Self {
        Self::with_reasoning_provider_and_cache_usage(
            reasoning_field,
            reasoning_source,
            None,
            false,
        )
    }

    fn with_reasoning_provider_and_cache_usage(
        reasoning_field: Option<String>,
        reasoning_source: Option<ProviderStateSourceV1>,
        cache_usage_format: Option<PromptCacheUsageFormat>,
        retain_final_reasoning: bool,
    ) -> Self {
        Self {
            buffer: Vec::new(),
            data_lines: Vec::new(),
            event_size: 0,
            event_limit: DEFAULT_SSE_EVENT_LIMIT,
            reasoning_field,
            reasoning_source,
            reasoning_content: String::new(),
            replayable_finish: false,
            retain_final_reasoning,
            reasoning_item_emitted: false,
            cache_usage_format,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_event_limit(event_limit: usize) -> Self {
        Self {
            event_limit,
            ..Self::with_reasoning_field(None)
        }
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<ProviderEvent>, ProviderError> {
        self.buffer.extend_from_slice(chunk);
        self.enforce_limit()?;
        let mut events = Vec::new();
        while let Some(newline) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=newline).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(event) = self.process_line(&line)? {
                events.extend(event);
            }
        }
        self.enforce_limit()?;
        Ok(events)
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut events = Vec::new();
        if !self.buffer.is_empty() {
            let mut line = std::mem::take(&mut self.buffer);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(event) = self.process_line(&line)? {
                events.extend(event);
            }
        }
        if let Some(event) = self.dispatch()? {
            events.extend(event);
        }
        Ok(events)
    }

    fn enforce_limit(&self) -> Result<(), ProviderError> {
        if self.event_size.saturating_add(self.buffer.len()) > self.event_limit {
            Err(ProviderError::EventTooLarge {
                limit: self.event_limit,
            })
        } else {
            Ok(())
        }
    }

    fn append_reasoning_content(&mut self, reasoning: &str) {
        if self.reasoning_source.is_none() {
            return;
        }
        let remaining = MAX_CHAT_REASONING_BYTES.saturating_sub(self.reasoning_content.len());
        if remaining == 0 {
            return;
        }
        let end = if reasoning.len() <= remaining {
            reasoning.len()
        } else {
            let mut end = remaining;
            while !reasoning.is_char_boundary(end) {
                end -= 1;
            }
            end
        };
        self.reasoning_content.push_str(&reasoning[..end]);
    }

    fn process_line(&mut self, line: &[u8]) -> Result<Option<Vec<ProviderEvent>>, ProviderError> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.first() == Some(&b':') {
            return Ok(None);
        }
        let colon = line.iter().position(|byte| *byte == b':');
        let (field, mut value) = match colon {
            Some(index) => (&line[..index], &line[index + 1..]),
            None => (line, &[][..]),
        };
        if field != b"data" {
            return Ok(None);
        }
        if value.first() == Some(&b' ') {
            value = &value[1..];
        }
        let separator = usize::from(!self.data_lines.is_empty());
        self.event_size = self.event_size.saturating_add(separator + value.len());
        if self.event_size > self.event_limit {
            return Err(ProviderError::EventTooLarge {
                limit: self.event_limit,
            });
        }
        self.data_lines.push(value.to_vec());
        Ok(None)
    }

    fn dispatch(&mut self) -> Result<Option<Vec<ProviderEvent>>, ProviderError> {
        if self.data_lines.is_empty() {
            self.event_size = 0;
            return Ok(None);
        }
        let lines = std::mem::take(&mut self.data_lines);
        self.event_size = 0;
        let mut data = Vec::new();
        for (index, line) in lines.into_iter().enumerate() {
            if index > 0 {
                data.push(b'\n');
            }
            data.extend(line);
        }
        let data = String::from_utf8(data).map_err(|_| ProviderError::InvalidUtf8)?;
        if data.trim().is_empty() {
            return Ok(Some(Vec::new()));
        }
        if data.trim() == "[DONE]" {
            let mut events = Vec::new();
            if self.replayable_finish && !self.reasoning_item_emitted {
                if let Some(source) = self.reasoning_source.clone() {
                    if !self.reasoning_content.is_empty() {
                        events.push(ProviderEvent::ResponseItem(
                            ProviderResponseItem::ChatReasoning {
                                source,
                                content: self.reasoning_content.clone(),
                            },
                        ));
                    }
                }
                self.reasoning_item_emitted = true;
            }
            events.push(ProviderEvent::Done);
            return Ok(Some(events));
        }
        let value: serde_json::Value = serde_json::from_str(&data)
            .map_err(|error| ProviderError::MalformedData(error.to_string()))?;
        let events = chat_completions_events(
            &value,
            self.reasoning_field.as_deref(),
            self.cache_usage_format,
        )?;
        for event in &events {
            match event {
                ProviderEvent::Reasoning(reasoning) => self.append_reasoning_content(reasoning),
                ProviderEvent::Finish { reason, .. } => {
                    self.replayable_finish = *reason == FinishReason::ToolCalls
                        || self.retain_final_reasoning && *reason == FinishReason::Stop;
                }
                _ => {}
            }
        }
        Ok(Some(events))
    }
}

fn usage_from_chat_completions(
    value: &serde_json::Value,
    format: Option<PromptCacheUsageFormat>,
) -> Result<Option<UsageInfo>, ProviderError> {
    let Some(usage) = value.get("usage") else {
        return Ok(None);
    };
    if usage.is_null() {
        return Ok(None);
    }
    let prompt_tokens = required_usage_token(usage, "prompt_tokens")?;
    let (cached_prompt_tokens, cache_write_tokens, cache_usage) =
        cache_usage_from_chat_shape(usage, prompt_tokens, format)?;
    let base = UsageInfo {
        prompt_tokens,
        completion_tokens: required_usage_token(usage, "completion_tokens")?,
        total_tokens: required_usage_token(usage, "total_tokens")?,
        cached_prompt_tokens,
        cache_write_tokens,
        reasoning_tokens: optional_usage_pointer(
            usage,
            "/completion_tokens_details/reasoning_tokens",
        )?,
        response_metadata: None,
        cache_usage_override: None,
    };
    base.with_cache_usage(cache_usage).map(Some).ok_or_else(|| {
        ProviderError::MalformedData("provider cache usage exceeds prompt tokens".into())
    })
}

fn cache_usage_from_chat_shape(
    usage: &serde_json::Value,
    prompt_tokens: u32,
    format: Option<PromptCacheUsageFormat>,
) -> Result<(Option<u32>, Option<u32>, crate::agent::stream::CacheUsage), ProviderError> {
    use crate::agent::stream::{CacheCount, CacheUsage};

    let openai_present = usage
        .pointer("/prompt_tokens_details/cached_tokens")
        .is_some()
        || usage
            .pointer("/prompt_tokens_details/cache_write_tokens")
            .is_some();
    let hit_miss_present = usage.get("prompt_cache_hit_tokens").is_some()
        || usage.get("prompt_cache_miss_tokens").is_some();
    let unknown = || (None, None, CacheUsage::UNKNOWN);

    let openai = || -> Result<_, ProviderError> {
        let read = optional_usage_pointer(usage, "/prompt_tokens_details/cached_tokens")?;
        let write = optional_usage_pointer(usage, "/prompt_tokens_details/cache_write_tokens")?;
        let miss = read
            .and_then(|read| prompt_tokens.checked_sub(read))
            .map_or(CacheCount::Unknown, CacheCount::Derived);
        Ok((
            read,
            write,
            CacheUsage::new(
                read.map_or(CacheCount::Unknown, CacheCount::Reported),
                write.map_or(CacheCount::Unknown, CacheCount::Reported),
                miss,
            ),
        ))
    };
    let hit_miss = || -> Result<_, ProviderError> {
        let hit = optional_usage_pointer(usage, "/prompt_cache_hit_tokens")?;
        let miss = optional_usage_pointer(usage, "/prompt_cache_miss_tokens")?;
        let (Some(hit), Some(miss)) = (hit, miss) else {
            return Err(ProviderError::MalformedData(
                "cache hit/miss usage subsets are incomplete".into(),
            ));
        };
        if hit.checked_add(miss) != Some(prompt_tokens) {
            return Err(ProviderError::MalformedData(
                "cache hit/miss usage does not equal prompt tokens".into(),
            ));
        }
        Ok((
            Some(hit),
            None,
            CacheUsage::new(
                CacheCount::Reported(hit),
                CacheCount::Unknown,
                CacheCount::Reported(miss),
            ),
        ))
    };

    match format {
        Some(PromptCacheUsageFormat::Auto) => {
            let recognized = match (openai_present, hit_miss_present) {
                (true, false) => openai(),
                (false, true) => hit_miss(),
                (false, false) => return Ok(unknown()),
                (true, true) => return Ok(unknown()),
            };
            Ok(recognized.unwrap_or_else(|_| unknown()))
        }
        Some(PromptCacheUsageFormat::OpenAiDetails) => {
            if hit_miss_present {
                return Err(ProviderError::MalformedData(
                    "unexpected hit/miss cache usage for openai_details contract".into(),
                ));
            }
            if openai_present {
                openai()
            } else {
                Ok(unknown())
            }
        }
        // A declared hit/miss contract owns cache accounting. Compatible
        // providers may also emit OpenAI-shaped prompt details, but those
        // supplemental fields cannot override or invalidate the authoritative
        // complete hit/miss pair.
        Some(PromptCacheUsageFormat::HitMiss) => hit_miss(),
        Some(PromptCacheUsageFormat::ReadWrite) => Err(ProviderError::MalformedData(
            "read_write cache usage is unavailable in chat_completions".into(),
        )),
        None => match (openai_present, hit_miss_present) {
            (false, false) => Ok(unknown()),
            (true, false) => openai(),
            (false, true) => hit_miss(),
            (true, true) => {
                let openai = openai()?;
                let hit_miss = hit_miss()?;
                if openai.0 == hit_miss.0 && openai.1.is_none() {
                    Ok(hit_miss)
                } else {
                    Err(ProviderError::MalformedData(
                        "provider cache usage fields are inconsistent".into(),
                    ))
                }
            }
        },
    }
}

fn shim_upstream_message(text: &str) -> String {
    let mut end = text.len().min(300);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("chatgpt-shim upstream error: {}", &text[..end])
}

fn chat_completions_events(
    value: &serde_json::Value,
    reasoning_field: Option<&str>,
    cache_usage_format: Option<PromptCacheUsageFormat>,
) -> Result<Vec<ProviderEvent>, ProviderError> {
    if let Some(message) = value
        .pointer("/error/message")
        .and_then(serde_json::Value::as_str)
    {
        return Err(ProviderError::Protocol(shim_upstream_message(message)));
    }
    let mut events = Vec::new();
    let usage = usage_from_chat_completions(value, cache_usage_format)?;
    let choices = value
        .get("choices")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| ProviderError::MalformedData("missing choices array".into()))?;
    if choices.is_empty() {
        if let Some(usage) = usage {
            events.push(ProviderEvent::Usage(usage));
        }
        return Ok(events);
    }
    for choice in choices {
        if let Some(delta) = choice.get("delta") {
            if let Some(field) = reasoning_field {
                if let Some(reasoning) = delta.get(field).and_then(serde_json::Value::as_str) {
                    if !reasoning.is_empty() {
                        events.push(ProviderEvent::Reasoning(reasoning.to_string()));
                    }
                }
            }
            if let Some(content) = delta.get("content").and_then(serde_json::Value::as_str) {
                if content.contains("[chatgpt-shim upstream error") {
                    return Err(ProviderError::Protocol(shim_upstream_message(content)));
                }
                if !content.is_empty() {
                    events.push(ProviderEvent::Text(content.to_string()));
                }
            }
            if let Some(tool_calls) = delta
                .get("tool_calls")
                .and_then(serde_json::Value::as_array)
            {
                for call in tool_calls {
                    let index = call
                        .get("index")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0) as usize;
                    if let Some(id) = call.get("id").and_then(serde_json::Value::as_str) {
                        let name = call
                            .pointer("/function/name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("");
                        events.push(ProviderEvent::ToolCallStart {
                            index,
                            id: id.to_string(),
                            name: name.to_string(),
                        });
                    }
                    if let Some(arguments) = call
                        .pointer("/function/arguments")
                        .and_then(serde_json::Value::as_str)
                    {
                        if !arguments.is_empty() {
                            events.push(ProviderEvent::ToolCallArg {
                                index,
                                arg: arguments.to_string(),
                            });
                        }
                    }
                }
            }
        }
        if let Some(reason) = choice
            .get("finish_reason")
            .and_then(serde_json::Value::as_str)
        {
            events.push(ProviderEvent::Finish {
                reason: FinishReason::parse(reason),
                usage: usage.clone(),
            });
        }
    }
    Ok(events)
}

#[derive(Debug, Default)]
struct ResponsesCallState {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
    added_arguments: Option<String>,
    started: bool,
}

#[derive(Debug, Default)]
struct ResponsesMetadataState {
    response_id: Option<String>,
    model: Option<String>,
    service_tier: Option<String>,
}

impl ResponsesMetadataState {
    fn observe(&mut self, response: &serde_json::Value) -> Result<(), ProviderError> {
        let observed = response_metadata_fields(response)?;
        reconcile_metadata_field(&mut self.response_id, observed.response_id, "response id")?;
        reconcile_metadata_field(&mut self.model, observed.model, "model")?;
        reconcile_metadata_field(
            &mut self.service_tier,
            observed.service_tier,
            "service tier",
        )
    }

    fn terminal(
        &mut self,
        response: &serde_json::Value,
        request_id_sha256: Option<String>,
    ) -> Result<Option<ProviderResponseMetadata>, ProviderError> {
        let terminal = response_metadata_fields(response)?;
        if self
            .response_id
            .as_ref()
            .zip(terminal.response_id.as_ref())
            .is_some_and(|(earlier, terminal)| earlier != terminal)
            || self
                .model
                .as_ref()
                .zip(terminal.model.as_ref())
                .is_some_and(|(earlier, terminal)| earlier != terminal)
            || self
                .service_tier
                .as_ref()
                .zip(terminal.service_tier.as_ref())
                .is_some_and(|(earlier, terminal)| earlier != terminal && earlier != "auto")
        {
            return Err(ProviderError::Protocol(
                "conflicting provider response metadata".into(),
            ));
        }
        let response_id = terminal.response_id.or_else(|| self.response_id.clone());
        let model = terminal.model.or_else(|| self.model.clone());
        let service_tier = terminal.service_tier.or_else(|| self.service_tier.clone());
        match (response_id, model, request_id_sha256) {
            (Some(_), Some(model), Some(request_id_sha256)) => Ok(Some(
                ProviderResponseMetadata::new(request_id_sha256, model, service_tier)?,
            )),
            _ => Ok(None),
        }
    }
}

fn reconcile_metadata_field(
    retained: &mut Option<String>,
    observed: Option<String>,
    field: &str,
) -> Result<(), ProviderError> {
    if let Some(observed) = observed {
        if retained
            .as_ref()
            .is_some_and(|retained| retained != &observed)
        {
            return Err(ProviderError::Protocol(format!(
                "conflicting provider response {field}"
            )));
        }
        *retained = Some(observed);
    }
    Ok(())
}

fn response_metadata_fields(
    response: &serde_json::Value,
) -> Result<ResponsesMetadataState, ProviderError> {
    let response_id = response
        .get("id")
        .map(|value| bounded_metadata_string(value, "id", 256))
        .transpose()?;
    let model = response
        .get("model")
        .map(|value| bounded_metadata_string(value, "model", 256))
        .transpose()?;
    let service_tier = response
        .get("service_tier")
        .filter(|value| !value.is_null())
        .map(|value| bounded_metadata_string(value, "service_tier", 32))
        .transpose()?;
    Ok(ResponsesMetadataState {
        response_id,
        model,
        service_tier,
    })
}

fn bounded_metadata_string(
    value: &serde_json::Value,
    field: &str,
    maximum: usize,
) -> Result<String, ProviderError> {
    let value = value.as_str().ok_or_else(|| {
        ProviderError::MalformedData(format!("provider response {field} must be text"))
    })?;
    if value.is_empty()
        || value.len() > maximum
        || !value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b':' | b'/')
        })
    {
        return Err(ProviderError::Protocol(format!(
            "provider response {field} is invalid"
        )));
    }
    Ok(value.to_string())
}

pub(crate) struct OpenAiResponsesDecoder {
    buffer: Vec<u8>,
    data_lines: Vec<Vec<u8>>,
    event_size: usize,
    event_limit: usize,
    calls: BTreeMap<usize, ResponsesCallState>,
    text: BTreeMap<(usize, usize), String>,
    reasoning: BTreeMap<(String, usize, usize), String>,
    source: ProviderStateSourceV1,
    privacy_prefix_sha256: Option<String>,
    output_items: BTreeMap<usize, serde_json::Value>,
    output_item_bytes: usize,
    metadata: ResponsesMetadataState,
    request_id_sha256: Option<String>,
    cache_usage_format: Option<PromptCacheUsageFormat>,
    completed: bool,
    saw_function_call: bool,
    chatgpt_plan: bool,
    /// SSE `event:` name for the frame currently being assembled. Cleared on dispatch.
    sse_event: String,
}

impl OpenAiResponsesDecoder {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::for_source(
            ProviderStateSourceV1::for_test("unknown", ProviderProtocol::OpenAiResponses),
            None,
        )
    }

    #[cfg(test)]
    fn with_request_id_for_test(request_id: &str) -> Self {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-request-id",
            reqwest::header::HeaderValue::try_from(request_id).unwrap(),
        );
        Self::for_source(
            ProviderStateSourceV1::for_test("unknown", ProviderProtocol::OpenAiResponses),
            provider_request_id_sha256(&headers).unwrap(),
        )
    }

    #[cfg(test)]
    fn for_source(source: ProviderStateSourceV1, request_id_sha256: Option<String>) -> Self {
        Self::for_source_with_cache_usage(source, request_id_sha256, None)
    }

    fn for_source_with_cache_usage(
        source: ProviderStateSourceV1,
        request_id_sha256: Option<String>,
        cache_usage_format: Option<PromptCacheUsageFormat>,
    ) -> Self {
        Self {
            buffer: Vec::new(),
            data_lines: Vec::new(),
            event_size: 0,
            event_limit: DEFAULT_SSE_EVENT_LIMIT,
            calls: BTreeMap::new(),
            text: BTreeMap::new(),
            reasoning: BTreeMap::new(),
            source,
            privacy_prefix_sha256: None,
            output_items: BTreeMap::new(),
            output_item_bytes: 0,
            metadata: ResponsesMetadataState::default(),
            request_id_sha256,
            cache_usage_format,
            completed: false,
            saw_function_call: false,
            chatgpt_plan: false,
            sse_event: String::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_event_limit(event_limit: usize) -> Self {
        Self {
            event_limit,
            ..Self::new()
        }
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<ProviderEvent>, ProviderError> {
        self.buffer.extend_from_slice(chunk);
        self.enforce_limit()?;
        let mut events = Vec::new();
        while let Some(newline) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=newline).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(event) = self.process_line(&line)? {
                events.extend(event);
            }
        }
        self.enforce_limit()?;
        Ok(events)
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut events = Vec::new();
        if !self.buffer.is_empty() {
            let mut line = std::mem::take(&mut self.buffer);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(event) = self.process_line(&line)? {
                events.extend(event);
            }
        }
        if let Some(event) = self.dispatch()? {
            events.extend(event);
        }
        Ok(events)
    }

    fn enforce_limit(&self) -> Result<(), ProviderError> {
        if self.event_size.saturating_add(self.buffer.len()) > self.event_limit {
            Err(ProviderError::EventTooLarge {
                limit: self.event_limit,
            })
        } else {
            Ok(())
        }
    }

    fn process_line(&mut self, line: &[u8]) -> Result<Option<Vec<ProviderEvent>>, ProviderError> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.first() == Some(&b':') {
            return Ok(None);
        }
        let colon = line.iter().position(|byte| *byte == b':');
        let (field, mut value) = match colon {
            Some(index) => (&line[..index], &line[index + 1..]),
            None => (line, &[][..]),
        };
        if field == b"event" {
            self.sse_event = String::from_utf8_lossy(value).trim().to_string();
            return Ok(None);
        }
        if field != b"data" {
            return Ok(None);
        }
        if value.first() == Some(&b' ') {
            value = &value[1..];
        }
        let separator = usize::from(!self.data_lines.is_empty());
        self.event_size = self.event_size.saturating_add(separator + value.len());
        if self.event_size > self.event_limit {
            return Err(ProviderError::EventTooLarge {
                limit: self.event_limit,
            });
        }
        self.data_lines.push(value.to_vec());
        Ok(None)
    }

    fn dispatch(&mut self) -> Result<Option<Vec<ProviderEvent>>, ProviderError> {
        if self.data_lines.is_empty() {
            self.event_size = 0;
            self.sse_event.clear();
            return Ok(None);
        }
        let lines = std::mem::take(&mut self.data_lines);
        let event_name = std::mem::take(&mut self.sse_event);
        self.event_size = 0;
        let mut data = Vec::new();
        for (index, line) in lines.into_iter().enumerate() {
            if index > 0 {
                data.push(b'\n');
            }
            data.extend(line);
        }
        let data = String::from_utf8(data).map_err(|_| ProviderError::InvalidUtf8)?;
        if data.trim().is_empty() || data.trim() == "[DONE]" {
            return Ok(Some(Vec::new()));
        }
        let named_check = event_name == crate::prose_recovery::DOOM_LOOP_CHECK_EVENT;
        let mut value: serde_json::Value = match serde_json::from_str(&data) {
            Ok(value) => value,
            Err(_) if named_check => return Ok(Some(Vec::new())),
            Err(error) => {
                return Err(ProviderError::MalformedData(format!(
                    "event={} {error}",
                    diagnostic_event_name(&event_name)
                )))
            }
        };
        if value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_none()
            && !event_name.is_empty()
        {
            if let Some(object) = value.as_object_mut() {
                object.insert("type".into(), serde_json::Value::String(event_name.clone()));
            }
        }
        let typed_check = value.get("type").and_then(serde_json::Value::as_str)
            == Some(crate::prose_recovery::DOOM_LOOP_CHECK_EVENT);
        if named_check || typed_check {
            if crate::prose_recovery::doom_loop_is_confident(&value) {
                return Err(ProviderError::StreamAnomaly(
                    crate::agent::stream::StreamAnomalyKind::RepetitionLoop,
                ));
            }
            return Ok(Some(Vec::new()));
        }
        Ok(Some(self.translate(&value)?))
    }

    fn translate(
        &mut self,
        value: &serde_json::Value,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        let event_type = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if matches!(event_type, "" | "ping") {
            return Ok(Vec::new());
        }
        if self.completed {
            return Err(ProviderError::Protocol(format!(
                "event received after response.completed type={}",
                diagnostic_event_name(event_type)
            )));
        }
        let mut events = Vec::new();
        match event_type {
            "response.created" | "response.queued" | "response.in_progress" => {
                let response = value.get("response").ok_or_else(|| {
                    ProviderError::MalformedData("missing response lifecycle metadata".into())
                })?;
                self.metadata.observe(response)?;
            }
            "response.output_item.added" => {
                let item = value.get("item").ok_or_else(|| {
                    ProviderError::MalformedData("missing response output item".into())
                })?;
                match required_string(item, "type")? {
                    "function_call" => {
                        let index = required_index(value, "output_index")?;
                        let id = required_string(item, "call_id")?;
                        let name = required_string(item, "name")?;
                        self.start_call(index, id, name, &mut events)?;
                        if let Some(arguments) = item
                            .get("arguments")
                            .and_then(serde_json::Value::as_str)
                            .filter(|value| !value.is_empty())
                        {
                            self.calls.entry(index).or_default().added_arguments =
                                Some(arguments.to_string());
                        }
                    }
                    "message"
                    | "reasoning"
                    | "code_interpreter_call"
                    | "web_search_call"
                    | "x_search_call"
                    | "custom_tool_call"
                    | "file_search_call"
                    | "mcp_call" => {}
                    _ => {}
                }
            }
            "response.output_item.done" => {
                let item = value.get("item").ok_or_else(|| {
                    ProviderError::MalformedData("missing completed response output item".into())
                })?;
                let index = required_index(value, "output_index")?;
                self.reconcile_completed_output_item(index, item, &mut events)?;
            }
            "response.output_text.delta" => {
                let output_index = required_index(value, "output_index")?;
                let content_index = required_index(value, "content_index")?;
                let delta = required_string(value, "delta")?;
                if !delta.is_empty() {
                    self.text
                        .entry((output_index, content_index))
                        .or_default()
                        .push_str(delta);
                    events.push(ProviderEvent::Text(delta.to_string()));
                }
            }
            "response.output_text.done" => {
                let key = (
                    required_index(value, "output_index")?,
                    required_index(value, "content_index")?,
                );
                let full = required_string(value, "text")?;
                reconcile_text(&mut self.text, key, full, ProviderEvent::Text, &mut events)?;
            }
            "response.reasoning_text.delta" | "response.reasoning_summary_text.delta" => {
                let output_index = required_index(value, "output_index")?;
                let part_index = value
                    .get("content_index")
                    .or_else(|| value.get("summary_index"))
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as usize;
                let delta = required_string(value, "delta")?;
                if !delta.is_empty() {
                    self.reasoning
                        .entry((event_type.to_string(), output_index, part_index))
                        .or_default()
                        .push_str(delta);
                    events.push(ProviderEvent::Reasoning(delta.to_string()));
                }
            }
            "response.reasoning_text.done" | "response.reasoning_summary_text.done" => {
                let output_index = required_index(value, "output_index")?;
                let part_index = value
                    .get("content_index")
                    .or_else(|| value.get("summary_index"))
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as usize;
                let delta_type = event_type.replace(".done", ".delta");
                let full = required_string(value, "text")?;
                reconcile_text(
                    &mut self.reasoning,
                    (delta_type, output_index, part_index),
                    full,
                    ProviderEvent::Reasoning,
                    &mut events,
                )?;
            }
            "response.function_call_arguments.delta" => {
                let index = required_index(value, "output_index")?;
                let delta = required_string(value, "delta")?;
                if !delta.is_empty() {
                    self.calls
                        .entry(index)
                        .or_default()
                        .arguments
                        .push_str(delta);
                    events.push(ProviderEvent::ToolCallArg {
                        index,
                        arg: delta.to_string(),
                    });
                }
            }
            "response.function_call_arguments.done" => {
                let index = required_index(value, "output_index")?;
                let arguments = required_string(value, "arguments")?;
                self.reconcile_call_arguments(index, arguments, &mut events)?;
            }
            "response.content_part.added"
            | "response.content_part.done"
            | "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done"
            | "response.code_interpreter_call.in_progress"
            | "response.code_interpreter_call.interpreting"
            | "response.code_interpreter_call.completed"
            | "response.code_interpreter_call_code.delta"
            | "response.code_interpreter_call_code.done" => {}
            event_type if hosted_progress_event(event_type) => {}
            // Codex emits advisory metadata between output and completion. It is
            // neither assistant output nor the terminal response metadata.
            "response.metadata" => {}
            "response.completed" => {
                let response = value.get("response").ok_or_else(|| {
                    ProviderError::MalformedData("missing completed response".into())
                })?;
                let status = response.get("status").and_then(serde_json::Value::as_str);
                if status != Some("completed") {
                    return Err(if status == Some("incomplete") {
                        responses_incomplete_error(response)
                    } else {
                        ProviderError::ResponseIncomplete
                    });
                }
                if crate::prose_recovery::doom_loop_is_confident(response) {
                    return Err(ProviderError::StreamAnomaly(
                        crate::agent::stream::StreamAnomalyKind::RepetitionLoop,
                    ));
                }
                let response_metadata = self
                    .metadata
                    .terminal(response, self.request_id_sha256.clone())?;
                let usage = responses_usage(response, response_metadata, self.cache_usage_format)?;
                if let Some(output) = response.get("output") {
                    let output = output.as_array().ok_or_else(|| {
                        ProviderError::MalformedData(
                            "completed response output must be an array".into(),
                        )
                    })?;
                    for (index, item) in output.iter().enumerate() {
                        self.reconcile_completed_output_item(index, item, &mut events)?;
                    }
                }
                events.extend(self.output_items.iter().map(|(output_index, item)| {
                    ProviderEvent::ResponseItem(ProviderResponseItem::ResponsesOutput {
                        source: self.source.clone(),
                        privacy_prefix_sha256: item
                            .get("encrypted_content")
                            .filter(|value| !value.is_null() && value.as_str() != Some(""))
                            .and(self.privacy_prefix_sha256.clone()),
                        output_index: *output_index,
                        item: item.clone(),
                    })
                }));
                self.completed = true;
                events.push(ProviderEvent::Finish {
                    reason: if self.saw_function_call {
                        FinishReason::ToolCalls
                    } else {
                        FinishReason::Stop
                    },
                    usage,
                });
                events.push(ProviderEvent::Done);
            }
            "response.failed" | "error" => {
                let code = value
                    .pointer("/response/error/code")
                    .or_else(|| value.pointer("/error/code"))
                    .or_else(|| value.get("code"))
                    .and_then(serde_json::Value::as_str);
                if self.chatgpt_plan {
                    let status = match code {
                        Some("subscription_sharing_usage_unavailable") => 503,
                        _ => 429,
                    };
                    let body = serde_json::to_string(value).unwrap_or_default();
                    let verdict =
                        crate::chatgpt_plan_auth::classify_chatgpt_plan_error(status, &body);
                    if verdict.is_usage_limit {
                        return Err(ProviderError::http_with_excerpt(
                            status,
                            verdict.user_message,
                        ));
                    }
                }
                // Keep the recognized refusal typed without exposing provider text.
                return Err(match code {
                    Some("cyber_policy") => ProviderError::ResponseRefused,
                    _ => ProviderError::ResponseFailed,
                });
            }
            "response.incomplete" => {
                return Err(value
                    .get("response")
                    .map(responses_incomplete_error)
                    .unwrap_or(ProviderError::ResponseIncomplete));
            }
            "response.refusal.delta" | "response.refusal.done" => {
                return Err(ProviderError::ResponseRefused);
            }
            _ => {}
        }
        Ok(events)
    }

    fn reconcile_completed_output_item(
        &mut self,
        output_index: usize,
        item: &serde_json::Value,
        events: &mut Vec<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let Some(kind) = classify_response_output_item(item)? else {
            return Ok(());
        };
        match kind {
            ResponsesOutputKind::Reasoning | ResponsesOutputKind::Hosted => {}
            ResponsesOutputKind::Message => {
                for (content_index, text) in
                    response_message_text_parts(item)?.into_iter().enumerate()
                {
                    reconcile_text(
                        &mut self.text,
                        (output_index, content_index),
                        text,
                        ProviderEvent::Text,
                        events,
                    )?;
                }
            }
            ResponsesOutputKind::FunctionCall => {
                let call_id = required_string(item, "call_id")?;
                let name = required_string(item, "name")?;
                self.start_call(output_index, call_id, name, events)?;
                self.reconcile_call_arguments(
                    output_index,
                    required_string(item, "arguments")?,
                    events,
                )?;
            }
        }
        self.record_response_output_item(output_index, item)
    }

    fn record_response_output_item(
        &mut self,
        output_index: usize,
        item: &serde_json::Value,
    ) -> Result<(), ProviderError> {
        if classify_response_output_item(item)?.is_none() {
            return Ok(());
        }
        validate_response_output_item(item)?;
        match self.output_items.get(&output_index) {
            Some(existing) if existing == item => Ok(()),
            Some(_) => Err(ProviderError::Protocol(
                "conflicting completed response output item".into(),
            )),
            None => {
                if self.output_items.len() >= MAX_RESPONSE_OUTPUT_ITEMS {
                    return Err(ProviderError::Protocol(
                        "too many response output items".into(),
                    ));
                }
                let item_bytes = response_output_item_bytes(item)?;
                let byte_limit = self.event_limit.min(MAX_RESPONSE_OUTPUT_BYTES);
                if self.output_item_bytes.saturating_add(item_bytes) > byte_limit {
                    return Err(ProviderError::EventTooLarge { limit: byte_limit });
                }
                let id = required_string(item, "id")?;
                if self.output_items.values().any(|existing| {
                    existing.get("id").and_then(serde_json::Value::as_str) == Some(id)
                }) {
                    return Err(ProviderError::Protocol(
                        "duplicate response output item id".into(),
                    ));
                }
                self.output_item_bytes += item_bytes;
                self.output_items.insert(output_index, item.clone());
                Ok(())
            }
        }
    }

    fn start_call(
        &mut self,
        index: usize,
        id: &str,
        name: &str,
        events: &mut Vec<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let call = self.calls.entry(index).or_default();
        if call.id.as_deref().is_some_and(|existing| existing != id)
            || call
                .name
                .as_deref()
                .is_some_and(|existing| existing != name)
        {
            return Err(ProviderError::Protocol(
                "conflicting response function-call identity".into(),
            ));
        }
        call.id = Some(id.to_string());
        call.name = Some(name.to_string());
        if !call.started {
            call.started = true;
            self.saw_function_call = true;
            events.push(ProviderEvent::ToolCallStart {
                index,
                id: id.to_string(),
                name: name.to_string(),
            });
        }
        Ok(())
    }

    fn reconcile_call_arguments(
        &mut self,
        index: usize,
        full: &str,
        events: &mut Vec<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let call = self.calls.get_mut(&index).ok_or_else(|| {
            ProviderError::Protocol("function arguments completed before function item".into())
        })?;
        if !call.started {
            return Err(ProviderError::Protocol(
                "function arguments completed before function identity".into(),
            ));
        }
        if let Some(added) = call.added_arguments.as_deref() {
            if added != full {
                return Err(ProviderError::Protocol(
                    "conflicting response function-call arguments".into(),
                ));
            }
        }
        let suffix = full.strip_prefix(&call.arguments).ok_or_else(|| {
            ProviderError::Protocol("conflicting response function-call arguments".into())
        })?;
        if !suffix.is_empty() {
            events.push(ProviderEvent::ToolCallArg {
                index,
                arg: suffix.to_string(),
            });
            call.arguments.push_str(suffix);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResponsesOutputKind {
    Reasoning,
    Message,
    FunctionCall,
    Hosted,
}

fn diagnostic_event_name(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return "unknown".into();
    }
    trimmed
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        .take(80)
        .collect()
}

fn classify_response_output_item(
    item: &serde_json::Value,
) -> Result<Option<ResponsesOutputKind>, ProviderError> {
    match validate_response_output_item(item) {
        Ok(kind) => Ok(Some(kind)),
        Err(ProviderError::Protocol(detail)) if detail == "unsupported response output item" => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn hosted_progress_event(event_type: &str) -> bool {
    event_type.starts_with("response.web_search_call.")
        || event_type.starts_with("response.x_search_call.")
        || event_type.starts_with("response.file_search_call.")
        || event_type.starts_with("response.mcp_call")
        || event_type.starts_with("response.custom_tool_call_input.")
}

fn responses_incomplete_error(response: &serde_json::Value) -> ProviderError {
    match response
        .pointer("/incomplete_details/reason")
        .and_then(serde_json::Value::as_str)
    {
        Some("max_output_tokens") => ProviderError::OutputTokenLimit,
        _ => ProviderError::ResponseIncomplete,
    }
}

fn validate_response_output_item(
    item: &serde_json::Value,
) -> Result<ResponsesOutputKind, ProviderError> {
    let object = item.as_object().ok_or_else(|| {
        ProviderError::MalformedData("response output item must be an object".into())
    })?;
    let id = object
        .get("id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| ProviderError::MalformedData("response output item is missing id".into()))?;
    if id.len() > MAX_RESPONSE_OUTPUT_ID_BYTES {
        return Err(ProviderError::MalformedData(
            "response output item id is too long".into(),
        ));
    }
    if object
        .get("status")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|status| status != "completed")
    {
        return Err(ProviderError::MalformedData(
            "response output item is not completed".into(),
        ));
    }
    let kind = match required_string(item, "type")? {
        "reasoning" => {
            validate_response_reasoning_parts(object, "summary", "summary_text")?;
            validate_response_reasoning_parts(object, "content", "reasoning_text")?;
            if object
                .get("encrypted_content")
                .is_some_and(|content| !content.is_string() && !content.is_null())
            {
                return Err(ProviderError::MalformedData(
                    "response reasoning encrypted_content must be text or null".into(),
                ));
            }
            ResponsesOutputKind::Reasoning
        }
        "message" => {
            if object.get("role").and_then(serde_json::Value::as_str) != Some("assistant") {
                return Err(ProviderError::MalformedData(
                    "response message item must have assistant role".into(),
                ));
            }
            let content = object
                .get("content")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| {
                    ProviderError::MalformedData(
                        "response message item content must be an array".into(),
                    )
                })?;
            for part in content {
                let part = part.as_object().ok_or_else(|| {
                    ProviderError::MalformedData(
                        "response message content must be an object".into(),
                    )
                })?;
                if part.get("type").and_then(serde_json::Value::as_str) != Some("output_text")
                    || part
                        .get("text")
                        .and_then(serde_json::Value::as_str)
                        .is_none()
                {
                    return Err(ProviderError::MalformedData(
                        "response message content has invalid type or text".into(),
                    ));
                }
                if part
                    .get("annotations")
                    .is_some_and(|annotations| !annotations.is_array())
                {
                    return Err(ProviderError::MalformedData(
                        "response message annotations must be an array".into(),
                    ));
                }
            }
            ResponsesOutputKind::Message
        }
        "function_call" => {
            for field in ["call_id", "name"] {
                let value = required_string(item, field)?;
                if value.is_empty() || value.len() > MAX_RESPONSE_OUTPUT_ID_BYTES {
                    return Err(ProviderError::MalformedData(format!(
                        "response function-call {field} is empty or too long"
                    )));
                }
            }
            required_string(item, "arguments")?;
            ResponsesOutputKind::FunctionCall
        }
        "web_search_call"
        | "x_search_call"
        | "custom_tool_call"
        | "code_interpreter_call"
        | "file_search_call"
        | "mcp_call" => ResponsesOutputKind::Hosted,
        _ => {
            return Err(ProviderError::Protocol(
                "unsupported response output item".into(),
            ));
        }
    };
    let mut nodes = 0usize;
    let mut stack = vec![(item, 1usize)];
    while let Some((value, depth)) = stack.pop() {
        if depth > MAX_RESPONSE_OUTPUT_DEPTH {
            return Err(ProviderError::Protocol(
                "response output item exceeds JSON depth limit".into(),
            ));
        }
        nodes = nodes.saturating_add(1);
        if nodes > MAX_RESPONSE_OUTPUT_NODES {
            return Err(ProviderError::Protocol(
                "response output item exceeds JSON node limit".into(),
            ));
        }
        match value {
            serde_json::Value::Array(values) => {
                stack.extend(values.iter().map(|value| (value, depth + 1)));
            }
            serde_json::Value::Object(values) => {
                stack.extend(values.values().map(|value| (value, depth + 1)));
            }
            _ => {}
        }
    }
    Ok(kind)
}

fn validate_response_reasoning_parts(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    expected_type: &str,
) -> Result<(), ProviderError> {
    let Some(parts) = object.get(field) else {
        return Ok(());
    };
    let parts = parts.as_array().ok_or_else(|| {
        ProviderError::MalformedData(format!("response reasoning item {field} must be an array"))
    })?;
    for part in parts {
        let part = part.as_object().ok_or_else(|| {
            ProviderError::MalformedData(format!(
                "response reasoning item {field} entry must be an object"
            ))
        })?;
        let part_type = part.get("type").and_then(serde_json::Value::as_str);
        let type_ok =
            part_type == Some(expected_type) || (field == "content" && part_type.is_none());
        if !type_ok
            || part
                .get("text")
                .and_then(serde_json::Value::as_str)
                .is_none()
        {
            return Err(ProviderError::MalformedData(format!(
                "response reasoning item {field} entry has invalid type or text"
            )));
        }
    }
    Ok(())
}

fn response_message_text_parts(item: &serde_json::Value) -> Result<Vec<&str>, ProviderError> {
    if validate_response_output_item(item)? != ResponsesOutputKind::Message {
        return Err(ProviderError::Protocol(
            "response output item is not a message".into(),
        ));
    }
    Ok(item["content"]
        .as_array()
        .expect("validated response message content")
        .iter()
        .map(|part| {
            part.get("text")
                .and_then(serde_json::Value::as_str)
                .expect("validated response message text")
        })
        .collect())
}

fn response_output_item_bytes(item: &serde_json::Value) -> Result<usize, ProviderError> {
    validate_response_output_item(item)?;
    serde_json::to_vec(item)
        .map(|bytes| bytes.len())
        .map_err(|error| ProviderError::MalformedData(error.to_string()))
}

pub(crate) fn response_output_items_for_replay<'a>(
    message: &'a ChatMessage,
    source: &ProviderStateSourceV1,
) -> Result<Option<Vec<&'a serde_json::Value>>, ProviderError> {
    let mut selected = message
        .response_items
        .iter()
        .filter_map(|response_item| match response_item {
            ProviderResponseItem::ResponsesOutput {
                source: item_source,
                output_index,
                item,
                ..
            } if item_source == source => Some((*output_index, item)),
            _ => None,
        })
        .collect::<Vec<_>>();
    if selected.is_empty() {
        return Ok(None);
    }
    if selected.len() > MAX_RESPONSE_OUTPUT_ITEMS {
        return Err(ProviderError::Protocol(
            "too many response output items".into(),
        ));
    }
    selected.sort_by_key(|(output_index, _)| *output_index);
    let mut ids = BTreeSet::new();
    let mut total_bytes = 0usize;
    for pair in selected.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(ProviderError::Protocol(
                "duplicate response output index".into(),
            ));
        }
    }
    for (_, item) in &selected {
        let bytes = response_output_item_bytes(item)?;
        total_bytes = total_bytes.saturating_add(bytes);
        if total_bytes > MAX_RESPONSE_OUTPUT_BYTES {
            return Err(ProviderError::EventTooLarge {
                limit: MAX_RESPONSE_OUTPUT_BYTES,
            });
        }
        let id = required_string(item, "id")?;
        if !ids.insert(id) {
            return Err(ProviderError::Protocol(
                "duplicate response output item id".into(),
            ));
        }
    }
    let selected = selected
        .into_iter()
        .map(|(_, item)| item)
        .collect::<Vec<_>>();
    validate_response_output_replay(message, &selected)?;
    Ok(Some(selected))
}

/// Outgoing Responses replay. `status` is output-only and rejected on input.
/// Reasoning content without `type` is also rejected; the API requires
/// `reasoning_text`. The stored item is left unchanged.
fn responses_replay_item(item: &serde_json::Value) -> serde_json::Value {
    let mut item = item.clone();
    let Some(object) = item.as_object_mut() else {
        return item;
    };
    if object.get("type").and_then(serde_json::Value::as_str) != Some("reasoning") {
        return item;
    }
    object.remove("status");
    if let Some(content) = object
        .get_mut("content")
        .and_then(serde_json::Value::as_array_mut)
    {
        for part in content {
            if let Some(part) = part.as_object_mut() {
                part.entry("type".to_string())
                    .or_insert_with(|| serde_json::Value::String("reasoning_text".into()));
            }
        }
    }
    item
}

fn validate_response_output_replay(
    message: &ChatMessage,
    items: &[&serde_json::Value],
) -> Result<(), ProviderError> {
    if message.content.as_str().is_none() {
        return Err(ProviderError::Protocol(
            "response assistant history must contain text".into(),
        ));
    }
    // The stored sentence is the local display view. The response item is the
    // provider's own message and is what this route replays. Filename privacy
    // makes those strings differ; that is not a failed turn. Outgoing
    // projection still masks known private names. A mismatched tool call is a
    // different action and still fails.
    let mut output_calls = Vec::new();
    for item in items {
        match validate_response_output_item(item)? {
            ResponsesOutputKind::Reasoning
            | ResponsesOutputKind::Message
            | ResponsesOutputKind::Hosted => {}
            ResponsesOutputKind::FunctionCall => output_calls.push((
                required_string(item, "call_id")?,
                required_string(item, "name")?,
                required_string(item, "arguments")?,
            )),
        }
    }
    let canonical_calls = message.tool_calls.as_deref().unwrap_or_default();
    if output_calls.len() != canonical_calls.len()
        || output_calls
            .iter()
            .zip(canonical_calls)
            .any(|((call_id, name, arguments), call)| {
                call.call_type != "function"
                    || *call_id != call.id
                    || *name != call.function.name
                    || !response_tool_arguments_match(arguments, &call.function.arguments)
            })
    {
        return Err(ProviderError::Protocol(
            "response output function calls do not match canonical assistant tool calls".into(),
        ));
    }
    Ok(())
}

fn response_tool_arguments_match(raw: &str, canonical: &str) -> bool {
    if raw == canonical {
        return true;
    }
    let Ok(canonical) = serde_json::from_str::<serde_json::Value>(canonical) else {
        return false;
    };
    let Ok(normalized) = crate::agent::stream::normalized_tool_arguments(raw) else {
        return false;
    };
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(&normalized) else {
        return false;
    };
    if !canonical.is_object() || !raw.is_object() {
        return false;
    }
    // Match the assembler's local view without rewriting provider-issued replay
    // items. Restore values once; tool/property names remain exact.
    canonical == raw || canonical == crate::provider_filter::restore_local_value(&raw)
}

fn required_string<'a>(
    value: &'a serde_json::Value,
    field: &str,
) -> Result<&'a str, ProviderError> {
    value
        .get(field)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ProviderError::MalformedData(format!("missing string field {field}")))
}

fn required_index(value: &serde_json::Value, field: &str) -> Result<usize, ProviderError> {
    value
        .get(field)
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| ProviderError::MalformedData(format!("missing integer field {field}")))
}

fn reconcile_text<K: Ord + Clone>(
    emitted: &mut BTreeMap<K, String>,
    key: K,
    full: &str,
    event: fn(String) -> ProviderEvent,
    events: &mut Vec<ProviderEvent>,
) -> Result<(), ProviderError> {
    let current = emitted.entry(key).or_default();
    let suffix = full
        .strip_prefix(current.as_str())
        .ok_or_else(|| ProviderError::Protocol("conflicting completed response text".into()))?;
    if !suffix.is_empty() {
        events.push(event(suffix.to_string()));
        current.push_str(suffix);
    }
    Ok(())
}

fn required_usage_token(usage: &serde_json::Value, field: &str) -> Result<u32, ProviderError> {
    let value = usage
        .get(field)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| ProviderError::MalformedData(format!("missing usage field {field}")))?;
    u32::try_from(value)
        .map_err(|_| ProviderError::MalformedData(format!("usage field {field} is too large")))
}

fn optional_usage_pointer(
    usage: &serde_json::Value,
    pointer: &str,
) -> Result<Option<u32>, ProviderError> {
    let Some(value) = usage.pointer(pointer) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let value = value.as_u64().ok_or_else(|| {
        ProviderError::MalformedData(format!("usage field {pointer} is not an integer"))
    })?;
    Ok(Some(u32::try_from(value).map_err(|_| {
        ProviderError::MalformedData(format!("usage field {pointer} is too large"))
    })?))
}

fn responses_usage(
    value: &serde_json::Value,
    response_metadata: Option<ProviderResponseMetadata>,
    format: Option<PromptCacheUsageFormat>,
) -> Result<Option<UsageInfo>, ProviderError> {
    let Some(usage) = value.get("usage") else {
        return Ok(None);
    };
    if usage.is_null() {
        return Ok(None);
    }
    let prompt_tokens = required_usage_token(usage, "input_tokens")?;
    let parse_cache = || -> Result<_, ProviderError> {
        use crate::agent::stream::{CacheCount, CacheUsage};
        let read = optional_usage_pointer(usage, "/input_tokens_details/cached_tokens")?;
        let write = optional_usage_pointer(usage, "/input_tokens_details/cache_write_tokens")?;
        let miss = read
            .and_then(|read| prompt_tokens.checked_sub(read))
            .map_or(CacheCount::Unknown, CacheCount::Derived);
        Ok((
            read,
            write,
            CacheUsage::new(
                read.map_or(CacheCount::Unknown, CacheCount::Reported),
                write.map_or(CacheCount::Unknown, CacheCount::Reported),
                miss,
            ),
        ))
    };
    let cache_present = usage
        .pointer("/input_tokens_details/cached_tokens")
        .is_some()
        || usage
            .pointer("/input_tokens_details/cache_write_tokens")
            .is_some();
    let (cached_prompt_tokens, cache_write_tokens, cache_usage) = match format {
        Some(PromptCacheUsageFormat::HitMiss | PromptCacheUsageFormat::ReadWrite) => {
            return Err(ProviderError::MalformedData(
                "configured cache usage shape is incompatible with openai_responses".into(),
            ));
        }
        Some(PromptCacheUsageFormat::Auto) if cache_present => {
            parse_cache().unwrap_or((None, None, crate::agent::stream::CacheUsage::UNKNOWN))
        }
        Some(PromptCacheUsageFormat::Auto) => {
            (None, None, crate::agent::stream::CacheUsage::UNKNOWN)
        }
        Some(PromptCacheUsageFormat::OpenAiDetails) | None if cache_present => parse_cache()?,
        Some(PromptCacheUsageFormat::OpenAiDetails) | None => {
            (None, None, crate::agent::stream::CacheUsage::UNKNOWN)
        }
    };
    let base = UsageInfo {
        prompt_tokens,
        completion_tokens: required_usage_token(usage, "output_tokens")?,
        total_tokens: required_usage_token(usage, "total_tokens")?,
        cached_prompt_tokens,
        cache_write_tokens,
        reasoning_tokens: optional_usage_pointer(usage, "/output_tokens_details/reasoning_tokens")?,
        response_metadata,
        cache_usage_override: None,
    };
    base.with_cache_usage(cache_usage).map(Some).ok_or_else(|| {
        ProviderError::MalformedData("provider cache usage exceeds prompt tokens".into())
    })
}

#[derive(Debug)]
enum AnthropicContentBlock {
    Text,
    Thinking,
    ToolUse {
        arguments: String,
        initial_arguments: Option<String>,
    },
    Ignored,
}

#[derive(Debug, Default)]
struct AnthropicUsageState {
    input_tokens: u32,
    cache_creation_input_tokens: Option<u32>,
    cache_read_input_tokens: Option<u32>,
    output_tokens: u32,
    observed: bool,
}

impl AnthropicUsageState {
    fn update_initial(
        &mut self,
        usage: &serde_json::Value,
        cache_usage_format: Option<PromptCacheUsageFormat>,
    ) -> Result<(), ProviderError> {
        self.input_tokens = anthropic_token(usage, "input_tokens")?;
        self.output_tokens = anthropic_optional_token(usage, "output_tokens")?.unwrap_or(0);
        let cache_tokens = || -> Result<(Option<u32>, Option<u32>), ProviderError> {
            Ok((
                anthropic_optional_token(usage, "cache_creation_input_tokens")?,
                anthropic_optional_token(usage, "cache_read_input_tokens")?,
            ))
        };
        let (write, read) = if cache_usage_format == Some(PromptCacheUsageFormat::Auto) {
            cache_tokens().unwrap_or((None, None))
        } else {
            cache_tokens()?
        };
        self.cache_creation_input_tokens = write;
        self.cache_read_input_tokens = read;
        self.observed = true;
        Ok(())
    }

    fn update_delta(&mut self, usage: &serde_json::Value) -> Result<(), ProviderError> {
        if let Some(value) = anthropic_optional_token(usage, "output_tokens")? {
            self.output_tokens = value;
            self.observed = true;
        }
        Ok(())
    }

    fn canonical(&self) -> Result<Option<UsageInfo>, ProviderError> {
        if !self.observed {
            return Ok(None);
        }
        let prompt_tokens = self
            .input_tokens
            .checked_add(self.cache_creation_input_tokens.unwrap_or(0))
            .and_then(|tokens| tokens.checked_add(self.cache_read_input_tokens.unwrap_or(0)))
            .ok_or_else(|| ProviderError::MalformedData("Anthropic input usage overflow".into()))?;
        let total_tokens = prompt_tokens
            .checked_add(self.output_tokens)
            .ok_or_else(|| ProviderError::MalformedData("Anthropic total usage overflow".into()))?;
        use crate::agent::stream::{CacheCount, CacheUsage};
        let miss = self
            .cache_read_input_tokens
            .and_then(|read| prompt_tokens.checked_sub(read))
            .map_or(CacheCount::Unknown, CacheCount::Derived);
        let base = UsageInfo {
            prompt_tokens,
            completion_tokens: self.output_tokens,
            total_tokens,
            cached_prompt_tokens: self.cache_read_input_tokens,
            cache_write_tokens: self.cache_creation_input_tokens,
            reasoning_tokens: None,
            response_metadata: None,
            cache_usage_override: None,
        };
        base.with_cache_usage(CacheUsage::new(
            self.cache_read_input_tokens
                .map_or(CacheCount::Unknown, CacheCount::Reported),
            self.cache_creation_input_tokens
                .map_or(CacheCount::Unknown, CacheCount::Reported),
            miss,
        ))
        .map(Some)
        .ok_or_else(|| ProviderError::MalformedData("Anthropic cache usage is invalid".into()))
    }
}

pub(crate) struct AnthropicMessagesDecoder {
    buffer: Vec<u8>,
    data_lines: Vec<Vec<u8>>,
    event_size: usize,
    event_limit: usize,
    blocks: BTreeMap<usize, AnthropicContentBlock>,
    usage: AnthropicUsageState,
    started: bool,
    finished: bool,
    completed: bool,
    cache_usage_format: Option<PromptCacheUsageFormat>,
    capture: Option<crate::provider_replay::AnthropicCapture>,
}

impl AnthropicMessagesDecoder {
    fn for_request(
        cache: Option<PromptCacheUsageFormat>,
        request: &crate::request::PreparedModelRequest,
        source: &ProviderStateSourceV1,
    ) -> Self {
        let mut decoder = Self::new_with_cache_usage(cache);
        if let Ok(body) = serialize_anthropic_messages_on_route(request, Some(source)) {
            decoder.capture = Some(crate::provider_replay::AnthropicCapture::new(
                source.clone(),
                request.model.clone(),
                &body,
            ));
        }
        decoder
    }

    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::new_with_cache_usage(None)
    }

    fn new_with_cache_usage(cache_usage_format: Option<PromptCacheUsageFormat>) -> Self {
        Self {
            buffer: Vec::new(),
            data_lines: Vec::new(),
            event_size: 0,
            event_limit: DEFAULT_SSE_EVENT_LIMIT,
            blocks: BTreeMap::new(),
            usage: AnthropicUsageState::default(),
            started: false,
            finished: false,
            completed: false,
            cache_usage_format,
            capture: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_event_limit(event_limit: usize) -> Self {
        Self {
            event_limit,
            ..Self::new()
        }
    }

    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<ProviderEvent>, ProviderError> {
        self.buffer.extend_from_slice(chunk);
        self.enforce_limit()?;
        let mut events = Vec::new();
        while let Some(newline) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=newline).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(event) = self.process_line(&line)? {
                events.extend(event);
            }
        }
        self.enforce_limit()?;
        Ok(events)
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut events = Vec::new();
        if !self.buffer.is_empty() {
            let mut line = std::mem::take(&mut self.buffer);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(event) = self.process_line(&line)? {
                events.extend(event);
            }
        }
        if let Some(event) = self.dispatch()? {
            events.extend(event);
        }
        Ok(events)
    }

    fn enforce_limit(&self) -> Result<(), ProviderError> {
        if self.event_size.saturating_add(self.buffer.len()) > self.event_limit {
            Err(ProviderError::EventTooLarge {
                limit: self.event_limit,
            })
        } else {
            Ok(())
        }
    }

    fn process_line(&mut self, line: &[u8]) -> Result<Option<Vec<ProviderEvent>>, ProviderError> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.first() == Some(&b':') {
            return Ok(None);
        }
        let colon = line.iter().position(|byte| *byte == b':');
        let (field, mut value) = match colon {
            Some(index) => (&line[..index], &line[index + 1..]),
            None => (line, &[][..]),
        };
        if field != b"data" {
            return Ok(None);
        }
        if value.first() == Some(&b' ') {
            value = &value[1..];
        }
        let separator = usize::from(!self.data_lines.is_empty());
        self.event_size = self.event_size.saturating_add(separator + value.len());
        if self.event_size > self.event_limit {
            return Err(ProviderError::EventTooLarge {
                limit: self.event_limit,
            });
        }
        self.data_lines.push(value.to_vec());
        Ok(None)
    }

    fn dispatch(&mut self) -> Result<Option<Vec<ProviderEvent>>, ProviderError> {
        if self.data_lines.is_empty() {
            self.event_size = 0;
            return Ok(None);
        }
        let lines = std::mem::take(&mut self.data_lines);
        self.event_size = 0;
        let mut data = Vec::new();
        for (index, line) in lines.into_iter().enumerate() {
            if index > 0 {
                data.push(b'\n');
            }
            data.extend(line);
        }
        let data = String::from_utf8(data).map_err(|_| ProviderError::InvalidUtf8)?;
        let value: serde_json::Value = serde_json::from_str(&data)
            .map_err(|error| ProviderError::MalformedData(error.to_string()))?;
        Ok(Some(self.translate(&value)?))
    }

    fn translate(
        &mut self,
        value: &serde_json::Value,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        if self.completed {
            return Err(ProviderError::Protocol(
                "event received after Anthropic message_stop".into(),
            ));
        }
        let event_type = required_string(value, "type")?;
        let mut events = Vec::new();
        match event_type {
            "message_start" => {
                if self.started {
                    return Err(ProviderError::Protocol(
                        "duplicate Anthropic message_start".into(),
                    ));
                }
                let message = value.get("message").ok_or_else(|| {
                    ProviderError::MalformedData("missing Anthropic message".into())
                })?;
                if message
                    .get("content")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|content| !content.is_empty())
                {
                    return Err(ProviderError::Protocol(
                        "Anthropic message_start contained nonempty content".into(),
                    ));
                }
                if let Some(usage) = message.get("usage") {
                    self.usage.update_initial(usage, self.cache_usage_format)?;
                }
                self.started = true;
            }
            "content_block_start" => {
                self.require_started()?;
                let index = required_index(value, "index")?;
                if self.blocks.contains_key(&index) {
                    return Err(ProviderError::Protocol(
                        "duplicate Anthropic content block".into(),
                    ));
                }
                let content = value.get("content_block").ok_or_else(|| {
                    ProviderError::MalformedData("missing Anthropic content block".into())
                })?;
                let block = match required_string(content, "type")? {
                    "text" => {
                        if let Some(text) = content
                            .get("text")
                            .and_then(serde_json::Value::as_str)
                            .filter(|text| !text.is_empty())
                        {
                            events.push(ProviderEvent::Text(text.to_string()));
                        }
                        AnthropicContentBlock::Text
                    }
                    "thinking" => {
                        if let Some(thinking) = content
                            .get("thinking")
                            .and_then(serde_json::Value::as_str)
                            .filter(|text| !text.is_empty())
                        {
                            events.push(ProviderEvent::Reasoning(thinking.to_string()));
                        }
                        AnthropicContentBlock::Thinking
                    }
                    "tool_use" => {
                        let id = required_string(content, "id")?;
                        let name = required_string(content, "name")?;
                        let input = content.get("input").ok_or_else(|| {
                            ProviderError::MalformedData("missing Anthropic tool-use input".into())
                        })?;
                        let input_object = input.as_object().ok_or_else(|| {
                            ProviderError::Protocol(
                                "Anthropic tool-use input was not an object".into(),
                            )
                        })?;
                        events.push(ProviderEvent::ToolCallStart {
                            index,
                            id: id.to_string(),
                            name: name.to_string(),
                        });
                        AnthropicContentBlock::ToolUse {
                            arguments: String::new(),
                            initial_arguments: (!input_object.is_empty()).then(|| {
                                serde_json::to_string(input).expect("JSON value serializes")
                            }),
                        }
                    }
                    _ => AnthropicContentBlock::Ignored,
                };
                self.blocks.insert(index, block);
            }
            "content_block_delta" => {
                self.require_started()?;
                let index = required_index(value, "index")?;
                let delta = value.get("delta").ok_or_else(|| {
                    ProviderError::MalformedData("missing Anthropic content delta".into())
                })?;
                let delta_type = required_string(delta, "type")?;
                let block = self.blocks.get_mut(&index).ok_or_else(|| {
                    ProviderError::Protocol("Anthropic delta has no active content block".into())
                })?;
                if delta_type == "refusal_delta" {
                    return Err(ProviderError::ResponseRefused);
                }
                match (delta_type, block) {
                    ("text_delta", AnthropicContentBlock::Text) => {
                        let text = required_string(delta, "text")?;
                        if !text.is_empty() {
                            events.push(ProviderEvent::Text(text.to_string()));
                        }
                    }
                    ("thinking_delta", AnthropicContentBlock::Thinking) => {
                        let thinking = required_string(delta, "thinking")?;
                        if !thinking.is_empty() {
                            events.push(ProviderEvent::Reasoning(thinking.to_string()));
                        }
                    }
                    ("input_json_delta", AnthropicContentBlock::ToolUse { arguments, .. }) => {
                        let partial = required_string(delta, "partial_json")?;
                        if !partial.is_empty() {
                            arguments.push_str(partial);
                            events.push(ProviderEvent::ToolCallArg {
                                index,
                                arg: partial.to_string(),
                            });
                        }
                    }
                    ("signature_delta", AnthropicContentBlock::Thinking)
                    | ("citations_delta", AnthropicContentBlock::Text)
                    | (_, AnthropicContentBlock::Ignored) => {}
                    (unknown, _)
                        if !matches!(
                            unknown,
                            "text_delta" | "thinking_delta" | "input_json_delta"
                        ) => {}
                    _ => {
                        return Err(ProviderError::Protocol(
                            "Anthropic delta did not match its content block".into(),
                        ))
                    }
                }
            }
            "content_block_stop" => {
                self.require_started()?;
                let index = required_index(value, "index")?;
                let block = self.blocks.remove(&index).ok_or_else(|| {
                    ProviderError::Protocol("Anthropic stop has no active content block".into())
                })?;
                if let AnthropicContentBlock::ToolUse {
                    arguments,
                    initial_arguments,
                } = block
                {
                    if let Some(initial) = initial_arguments {
                        if !arguments.is_empty() {
                            return Err(ProviderError::Protocol(
                                "Anthropic tool input conflicted with streamed fragments".into(),
                            ));
                        }
                        events.push(ProviderEvent::ToolCallArg {
                            index,
                            arg: initial,
                        });
                    } else if arguments.is_empty() {
                        events.push(ProviderEvent::ToolCallArg {
                            index,
                            arg: "{}".into(),
                        });
                    }
                }
            }
            "message_delta" => {
                self.require_started()?;
                if let Some(usage) = value.get("usage") {
                    self.usage.update_delta(usage)?;
                }
                let delta = value.get("delta").ok_or_else(|| {
                    ProviderError::MalformedData("missing Anthropic message delta".into())
                })?;
                if let Some(reason) = delta.get("stop_reason").and_then(serde_json::Value::as_str) {
                    if self.finished {
                        return Err(ProviderError::Protocol(
                            "duplicate Anthropic stop reason".into(),
                        ));
                    }
                    if reason == "refusal" {
                        return Err(ProviderError::ResponseRefused);
                    }
                    self.finished = true;
                    events.push(ProviderEvent::Finish {
                        reason: match reason {
                            "end_turn" | "stop_sequence" => FinishReason::Stop,
                            "tool_use" => FinishReason::ToolCalls,
                            "max_tokens" | "model_context_window_exceeded" => FinishReason::Length,
                            other => FinishReason::Other(other.to_string()),
                        },
                        usage: self.usage.canonical()?,
                    });
                }
            }
            "message_stop" => {
                self.require_started()?;
                if !self.blocks.is_empty() {
                    return Err(ProviderError::Protocol(
                        "Anthropic message stopped with active content blocks".into(),
                    ));
                }
                if !self.finished {
                    return Err(ProviderError::PrematureEof);
                }
                self.completed = true;
                events.push(ProviderEvent::Done);
            }
            "error" => return Err(ProviderError::ResponseFailed),
            "ping" => {}
            _ => {}
        }
        if let Some(capture) = &mut self.capture {
            if let Some(item) = capture.accept(value)? {
                let index = events
                    .iter()
                    .position(|event| matches!(event, ProviderEvent::Done))
                    .unwrap_or(events.len());
                events.insert(index, ProviderEvent::ResponseItem(item));
            }
        }
        Ok(events)
    }

    fn require_started(&self) -> Result<(), ProviderError> {
        if self.started {
            Ok(())
        } else {
            Err(ProviderError::Protocol(
                "Anthropic event arrived before message_start".into(),
            ))
        }
    }
}

fn anthropic_token(value: &serde_json::Value, field: &str) -> Result<u32, ProviderError> {
    anthropic_optional_token(value, field)?
        .ok_or_else(|| ProviderError::MalformedData(format!("missing usage field {field}")))
}

fn anthropic_optional_token(
    value: &serde_json::Value,
    field: &str,
) -> Result<Option<u32>, ProviderError> {
    let Some(value) = value.get(field) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let value = value.as_u64().ok_or_else(|| {
        ProviderError::MalformedData(format!("usage field {field} is not an integer"))
    })?;
    Ok(Some(u32::try_from(value).map_err(|_| {
        ProviderError::MalformedData(format!("usage field {field} is too large"))
    })?))
}

impl ProviderStreamDecoder {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<ProviderEvent>, ProviderError> {
        match self {
            Self::ChatCompletions(decoder) => decoder.push(chunk),
            Self::OpenAiResponses(decoder) => decoder.push(chunk),
            Self::AnthropicMessages(decoder) => decoder.push(chunk),
            Self::Google(decoder) => decoder.push(chunk),
        }
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<ProviderEvent>, ProviderError> {
        match self {
            Self::ChatCompletions(decoder) => decoder.finish(),
            Self::OpenAiResponses(decoder) => decoder.finish(),
            Self::AnthropicMessages(decoder) => decoder.finish(),
            Self::Google(decoder) => decoder.finish(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct ChatCompletionsRequest {
    model: String,
    messages: Vec<ChatCompletionsMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<ToolDef>>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<ReasoningEffort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ReasoningRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<ThinkingRequest>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatCompletionsMessage {
    role: String,
    content: ChatCompletionsContent,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<crate::agent::client::ToolCallMsg>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum ChatCompletionsContent {
    Text(String),
    Blocks(Vec<ChatCompletionsContentBlock>),
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ChatCompletionsContentBlock {
    Text { text: String },
    ImageUrl { image_url: ChatCompletionsImageUrl },
}

#[derive(Debug, Clone, Serialize)]
struct ChatCompletionsImageUrl {
    url: String,
}

#[derive(Debug, Clone, Serialize)]
struct ReasoningRequest {
    effort: ReasoningEffort,
}

#[derive(Debug, Clone, Serialize)]
struct ThinkingRequest {
    #[serde(rename = "type")]
    thinking_type: &'static str,
}

fn chat_completions_request(
    request: &crate::request::PreparedModelRequest,
    source: &ProviderStateSourceV1,
    contract: Option<crate::provider_contract::FirstPartyContract>,
) -> Result<ChatCompletionsRequest, ProviderError> {
    let (reasoning_effort, reasoning, thinking) = match contract
        .map(|contract| contract.chat_reasoning_wire(request.options.reasoning_effort))
        .unwrap_or(crate::provider_contract::ChatReasoningWire::Generic)
    {
        crate::provider_contract::ChatReasoningWire::Mimo { enabled } => (
            None,
            None,
            Some(ThinkingRequest {
                thinking_type: if enabled { "enabled" } else { "disabled" },
            }),
        ),
        crate::provider_contract::ChatReasoningWire::DeepSeek { enabled, effort } => (
            effort,
            None,
            Some(ThinkingRequest {
                thinking_type: if enabled { "enabled" } else { "disabled" },
            }),
        ),
        crate::provider_contract::ChatReasoningWire::Generic => match (
            request.options.reasoning_effort,
            request.options.reasoning_request_format,
        ) {
            (Some(effort), Some(ReasoningRequestFormat::ReasoningEffort)) => {
                (Some(effort), None, None)
            }
            (Some(effort), Some(ReasoningRequestFormat::ReasoningObject)) => {
                (None, Some(ReasoningRequest { effort }), None)
            }
            _ => (None, None, None),
        },
    };
    // ChatGPT's consumer chat has no tool channel. The local shim turns a
    // tools array, and any tool-call history, into TOOL_CALL text in the
    // transcript. Send the spoken messages only.
    let plain_chat = crate::chatgpt_plan_auth::consumer_chat_shim(&source.provider);
    let mut messages = request
        .messages
        .iter()
        .filter(|message| !plain_chat || message.role != "tool")
        .filter_map(|message| {
            if plain_chat && message.tool_calls.is_some() {
                if message.content.as_str().is_none_or(str::is_empty) {
                    return None;
                }
                let mut spoken = message.clone();
                spoken.tool_calls = None;
                spoken.tool_call_id = None;
                return Some(chat_completions_message(&spoken, contract, source));
            }
            Some(chat_completions_message(message, contract, source))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut replay_budget = MAX_CHAT_REASONING_BYTES;
    for message in messages.iter_mut().rev() {
        let Some(reasoning) = message.reasoning_content.as_mut() else {
            continue;
        };
        if reasoning.len() <= replay_budget {
            replay_budget = replay_budget.saturating_sub(reasoning.len());
        } else {
            message.reasoning_content = None;
        }
    }
    Ok(ChatCompletionsRequest {
        model: request.model.clone(),
        messages,
        tools: (!plain_chat && !request.tools.is_empty()).then(|| request.tools.clone()),
        stream: true,
        reasoning_effort,
        reasoning,
        thinking,
    })
}

fn chat_completions_message(
    message: &ChatMessage,
    contract: Option<crate::provider_contract::FirstPartyContract>,
    source: &ProviderStateSourceV1,
) -> Result<ChatCompletionsMessage, ProviderError> {
    let content = if let Some(text) = message.content.as_str() {
        ChatCompletionsContent::Text(text.to_string())
    } else {
        if message.role != "user" {
            return Err(ProviderError::Protocol(
                "image content is supported only on user messages".into(),
            ));
        }
        ChatCompletionsContent::Blocks(
            message
                .content
                .blocks()
                .iter()
                .map(|block| match block {
                    crate::image_content::ModelContentBlock::Text(text) => {
                        ChatCompletionsContentBlock::Text { text: text.clone() }
                    }
                    crate::image_content::ModelContentBlock::Image(image) => {
                        ChatCompletionsContentBlock::ImageUrl {
                            image_url: ChatCompletionsImageUrl {
                                url: image.data_url(),
                            },
                        }
                    }
                })
                .collect(),
        )
    };
    let reasoning_content = if message.role == "assistant"
        && contract.is_some_and(|contract| {
            contract.replays_chat_reasoning()
                && (message.tool_calls.is_some()
                    || contract.family() == crate::provider_contract::FirstPartyProvider::DeepSeek)
        }) {
        let mut matches = message.response_items.iter().filter_map(|item| match item {
            ProviderResponseItem::ChatReasoning {
                source: item_source,
                content,
            } if item_source == source => Some(content),
            _ => None,
        });
        let reasoning_content = matches.next().cloned();
        if matches.next().is_some() {
            return Err(ProviderError::Protocol(
                "assistant message contains duplicate Chat reasoning state".into(),
            ));
        }
        reasoning_content
    } else {
        None
    };
    Ok(ChatCompletionsMessage {
        role: message.role.clone(),
        content,
        reasoning_content,
        tool_calls: message.tool_calls.clone(),
        tool_call_id: message.tool_call_id.clone(),
    })
}

fn serialize_chat_completions(
    request: &crate::request::PreparedModelRequest,
    source: &ProviderStateSourceV1,
    contract: Option<crate::provider_contract::FirstPartyContract>,
) -> Result<Vec<u8>, ProviderError> {
    serde_json::to_vec(&chat_completions_request(request, source, contract)?).map_err(|_| {
        ProviderError::Protocol("could not serialize the prepared provider request".into())
    })
}

#[derive(Debug, Clone, Serialize)]
struct OpenAiResponsesRequest {
    #[serde(skip)]
    privacy_prefixes: Vec<(usize, String)>,
    model: String,
    input: Vec<OpenAiResponsesInputItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<serde_json::Value>>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ReasoningRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    include: Option<Vec<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    store: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<crate::agent::client::OpenAiServiceTier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_options: Option<PromptCacheOptions>,
}

#[derive(Debug, Clone, Serialize)]
struct PromptCacheOptions {
    mode: &'static str,
}

#[derive(Debug, Clone, Serialize)]
struct PromptCacheBreakpoint {
    mode: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum OpenAiResponsesInputItem {
    /// User-imported history still passes through final outbound filtering.
    /// It is intentionally not a locally authenticated Output replay item.
    Imported(Box<serde_json::value::RawValue>),
    Output(serde_json::Value),
    Message {
        role: String,
        content: OpenAiResponsesMessageContent,
    },
    FunctionCall {
        #[serde(rename = "type")]
        item_type: &'static str,
        call_id: String,
        name: String,
        arguments: String,
    },
    FunctionCallOutput {
        #[serde(rename = "type")]
        item_type: &'static str,
        call_id: String,
        output: String,
    },
    AdditionalTools {
        #[serde(rename = "type")]
        item_type: &'static str,
        role: &'static str,
        tools: Vec<serde_json::Value>,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum OpenAiResponsesMessageContent {
    Text(String),
    Blocks(Vec<OpenAiResponsesContentBlock>),
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OpenAiResponsesContentBlock {
    InputText {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_cache_breakpoint: Option<PromptCacheBreakpoint>,
    },
    InputImage {
        image_url: String,
    },
}

#[derive(Debug, Clone, Serialize)]
struct OpenAiResponsesTool {
    #[serde(rename = "type")]
    tool_type: &'static str,
    name: String,
    description: String,
    parameters: serde_json::Value,
    strict: bool,
}

fn openai_responses_request(
    request: &crate::request::PreparedModelRequest,
    source: &ProviderStateSourceV1,
    contract: Option<crate::provider_contract::FirstPartyContract>,
    options: Option<&OpenAiResponsesRequestOptions>,
    prompt_cache: Option<&OpenAiPromptCacheRequest>,
) -> Result<OpenAiResponsesRequest, ProviderError> {
    let stable_prefix_index = prompt_cache
        .filter(|cache| cache.policy == PromptCachePolicy::StablePrefix)
        .and_then(|cache| cache.stable_prefix_messages)
        .and_then(|count| count.checked_sub(1));
    if prompt_cache.is_some_and(|cache| {
        cache.policy == PromptCachePolicy::StablePrefix && stable_prefix_index.is_none()
    }) {
        return Err(ProviderError::Protocol(
            "stable-prefix caching requires a typed non-empty instruction boundary".into(),
        ));
    }
    if let Some(index) = stable_prefix_index {
        if index >= request.messages.len()
            || request.messages[..=index]
                .iter()
                .any(|message| !matches!(message.role.as_str(), "system" | "developer"))
        {
            return Err(ProviderError::Protocol(
                "prompt cache stable boundary is not a leading instruction prefix".into(),
            ));
        }
    }
    let mut input = request
        .imported_history
        .as_ref()
        .map_or_else(Vec::new, |history| {
            history
                .items()
                .iter()
                .cloned()
                .map(OpenAiResponsesInputItem::Imported)
                .collect()
        });
    let mut privacy_prefixes = Vec::new();
    let mut message_end = Vec::with_capacity(request.messages.len().saturating_add(1));
    message_end.push(input.len());
    for (message_index, message) in request.messages.iter().enumerate() {
        match message.role.as_str() {
            "system" | "developer" | "user" => {
                if message.tool_calls.is_some()
                    || message.tool_call_id.is_some()
                    || !message.response_items.is_empty()
                {
                    return Err(ProviderError::Protocol(
                        "invalid tool metadata on response input message".into(),
                    ));
                }
                input.push(OpenAiResponsesInputItem::Message {
                    role: message.role.clone(),
                    content: openai_responses_content(
                        message,
                        contract,
                        stable_prefix_index == Some(message_index),
                    )?,
                });
            }
            "assistant" => {
                let content = message.content.as_str().ok_or_else(|| {
                    ProviderError::Protocol(
                        "image content is supported only on user messages".into(),
                    )
                })?;
                let calls = message.tool_calls.as_deref().unwrap_or_default();
                if message.tool_call_id.is_some() {
                    return Err(ProviderError::Protocol(
                        "invalid tool result identifier on assistant message".into(),
                    ));
                }
                if let Some(items) = response_output_items_for_replay(message, source)? {
                    if source.privacy_policy_digest.is_some() {
                        for response in &message.response_items {
                            if response
                                .opaque_source()
                                .is_some_and(|origin| origin == source)
                            {
                                let ProviderResponseItem::ResponsesOutput {
                                    privacy_prefix_sha256,
                                    ..
                                } = response
                                else {
                                    continue;
                                };
                                let prefix = privacy_prefix_sha256.clone().ok_or_else(|| ProviderError::PrivacyBlocked {
                                    detail: "Opaque Responses history has no host prefix receipt; use /filter continue".into(),
                                })?;
                                privacy_prefixes.push((input.len(), prefix));
                            }
                        }
                    }
                    input.extend(
                        items.into_iter().map(|item| {
                            OpenAiResponsesInputItem::Output(responses_replay_item(item))
                        }),
                    );
                } else {
                    if !content.is_empty() || calls.is_empty() {
                        input.push(OpenAiResponsesInputItem::Message {
                            role: message.role.clone(),
                            content: OpenAiResponsesMessageContent::Text(content.to_string()),
                        });
                    }
                    for call in calls {
                        if call.call_type != "function" {
                            return Err(ProviderError::Protocol(
                                "openai_responses supports function tool calls only".into(),
                            ));
                        }
                        input.push(OpenAiResponsesInputItem::FunctionCall {
                            item_type: "function_call",
                            call_id: call.id.clone(),
                            name: call.function.name.clone(),
                            arguments: call.function.arguments.clone(),
                        });
                    }
                }
            }
            "tool" => {
                let content = message
                    .content
                    .as_str()
                    .ok_or_else(|| ProviderError::Protocol("tool results must be text".into()))?;
                if message.tool_calls.is_some() || !message.response_items.is_empty() {
                    return Err(ProviderError::Protocol(
                        "invalid nested tool call on tool result".into(),
                    ));
                }
                let call_id = message.tool_call_id.clone().ok_or_else(|| {
                    ProviderError::Protocol("tool result is missing call_id".into())
                })?;
                input.push(OpenAiResponsesInputItem::FunctionCallOutput {
                    item_type: "function_call_output",
                    call_id,
                    output: content.to_string(),
                });
            }
            _ => {
                return Err(ProviderError::Protocol(
                    "unsupported response input message role".into(),
                ));
            }
        }
        message_end.push(input.len());
    }
    let xai = contract.is_some_and(|contract| {
        contract.family() == crate::provider_contract::FirstPartyProvider::Xai
    });
    let additional_plan = (!xai)
        .then(|| {
            request.inline_tool_plan.as_ref().filter(|plan| {
                plan.active
                    && crate::anthropic_inline_tools::openai_additional_tools_active(request)
            })
        })
        .flatten();
    if let Some(plan) = additional_plan {
        if !plan.changes.is_empty()
            && !insert_openai_additional_tools(
                &mut input,
                &mut privacy_prefixes,
                &message_end,
                &plan.changes,
            )
        {
            let mut fallback = request.clone();
            if let Some(plan) = fallback.inline_tool_plan.as_mut() {
                plan.active = false;
            }
            return openai_responses_request(&fallback, source, contract, options, prompt_cache);
        }
    }
    let wire_tools = additional_plan
        .map(|plan| plan.wire_tools.as_slice())
        .unwrap_or(request.tools.as_slice());
    let mut tool_values = Vec::new();
    for tool in wire_tools {
        if tool.def_type != "function" {
            return Err(ProviderError::Protocol(
                "openai_responses supports function tools only".into(),
            ));
        }
        if xai && tool.function.name == "web_search" {
            continue;
        }
        tool_values.push(
            serde_json::to_value(OpenAiResponsesTool {
                tool_type: "function",
                name: tool.function.name.clone(),
                description: tool.function.description.clone(),
                parameters: tool.function.parameters.clone(),
                strict: false,
            })
            .map_err(|_| {
                ProviderError::Protocol("could not serialize the prepared provider request".into())
            })?,
        );
    }
    if xai {
        tool_values.push(serde_json::json!({"type": "web_search"}));
        tool_values.push(serde_json::json!({"type": "x_search"}));
        tool_values.push(serde_json::json!({"type": "code_interpreter"}));
    }
    let tools = (!tool_values.is_empty()).then_some(tool_values);
    let reasoning_effort = match contract {
        Some(contract) => contract
            .responses_reasoning_effort(request.options.reasoning_effort)
            .map_err(|message| ProviderError::Protocol(message.into()))?,
        None => request.options.reasoning_effort,
    };
    let (prompt_cache_key, prompt_cache_options) = match prompt_cache {
        Some(OpenAiPromptCacheRequest {
            policy: PromptCachePolicy::Automatic,
            key,
            ..
        }) => (key.clone(), None),
        Some(OpenAiPromptCacheRequest {
            policy: PromptCachePolicy::StablePrefix,
            key,
            ..
        }) => (key.clone(), Some(PromptCacheOptions { mode: "explicit" })),
        Some(OpenAiPromptCacheRequest {
            policy: PromptCachePolicy::Off,
            ..
        }) => (None, Some(PromptCacheOptions { mode: "explicit" })),
        None => (None, None),
    };
    Ok(OpenAiResponsesRequest {
        privacy_prefixes,
        model: request.model.clone(),
        input,
        tools,
        stream: true,
        reasoning: reasoning_effort.map(|effort| ReasoningRequest { effort }),
        include: {
            let mut include = Vec::new();
            if contract.is_some_and(|contract| contract.includes_encrypted_reasoning()) {
                include.push("reasoning.encrypted_content");
            }
            if xai {
                include.push("no_inline_citations");
            }
            (!include.is_empty()).then_some(include)
        },
        max_output_tokens: if contract.is_some_and(|contract| {
            contract.family() == crate::provider_contract::FirstPartyProvider::OpenAiChatGpt
        }) {
            None
        } else {
            options.and_then(|options| options.max_output_tokens())
        },
        store: if contract.is_some_and(|contract| contract.includes_encrypted_reasoning()) {
            Some(false)
        } else {
            options.map(|options| options.store())
        },
        service_tier: options.and_then(|options| options.service_tier()),
        prompt_cache_key,
        prompt_cache_options,
    })
}

fn insert_openai_additional_tools(
    input: &mut Vec<OpenAiResponsesInputItem>,
    privacy_prefixes: &mut [(usize, String)],
    message_end: &[usize],
    changes: &[crate::anthropic_inline_tools::InlineToolChange],
) -> bool {
    let mut inserted = 0usize;
    for change in changes {
        if change.anchor_message_index >= message_end.len() {
            return false;
        }
        let mut tools = Vec::new();
        for tool in &change.added_or_changed {
            if tool.def_type != "function" {
                return false;
            }
            let Ok(value) = serde_json::to_value(OpenAiResponsesTool {
                tool_type: "function",
                name: tool.function.name.clone(),
                description: tool.function.description.clone(),
                parameters: tool.function.parameters.clone(),
                strict: false,
            }) else {
                return false;
            };
            tools.push(value);
        }
        if tools.is_empty() {
            if !change.removed.is_empty() {
                return false;
            }
            continue;
        }
        let index = message_end[change.anchor_message_index].saturating_add(inserted);
        if index > input.len() {
            return false;
        }
        input.insert(
            index,
            OpenAiResponsesInputItem::AdditionalTools {
                item_type: "additional_tools",
                role: "developer",
                tools,
            },
        );
        for (prefix_index, _) in privacy_prefixes.iter_mut() {
            if *prefix_index >= index {
                *prefix_index = prefix_index.saturating_add(1);
            }
        }
        inserted = inserted.saturating_add(1);
    }
    true
}

fn openai_responses_content(
    message: &ChatMessage,
    contract: Option<crate::provider_contract::FirstPartyContract>,
    cache_breakpoint: bool,
) -> Result<OpenAiResponsesMessageContent, ProviderError> {
    if let Some(text) = message.content.as_str() {
        if cache_breakpoint {
            return Ok(OpenAiResponsesMessageContent::Blocks(vec![
                OpenAiResponsesContentBlock::InputText {
                    text: text.to_string(),
                    prompt_cache_breakpoint: Some(PromptCacheBreakpoint { mode: "explicit" }),
                },
            ]));
        }
        return Ok(OpenAiResponsesMessageContent::Text(text.to_string()));
    }
    if message.role != "user" {
        return Err(ProviderError::Protocol(
            "image content is supported only on user messages".into(),
        ));
    }
    if contract.is_some_and(|contract| !contract.supports_images())
        && message
            .content
            .blocks()
            .iter()
            .any(|block| matches!(block, crate::image_content::ModelContentBlock::Image(_)))
    {
        return Err(ProviderError::Protocol(
            "configured first-party model does not support image input".into(),
        ));
    }
    Ok(OpenAiResponsesMessageContent::Blocks(
        message
            .content
            .blocks()
            .iter()
            .map(|block| match block {
                crate::image_content::ModelContentBlock::Text(text) => {
                    OpenAiResponsesContentBlock::InputText {
                        text: text.clone(),
                        prompt_cache_breakpoint: None,
                    }
                }
                crate::image_content::ModelContentBlock::Image(image) => {
                    OpenAiResponsesContentBlock::InputImage {
                        image_url: image.data_url(),
                    }
                }
            })
            .collect(),
    ))
}

#[cfg(test)]
fn serialize_openai_responses(
    request: &crate::request::PreparedModelRequest,
    source: &ProviderStateSourceV1,
    contract: Option<crate::provider_contract::FirstPartyContract>,
    options: Option<&OpenAiResponsesRequestOptions>,
    prompt_cache: Option<&OpenAiPromptCacheRequest>,
) -> Result<Vec<u8>, ProviderError> {
    serde_json::to_vec(&openai_responses_request(
        request,
        source,
        contract,
        options,
        prompt_cache,
    )?)
    .map_err(|_| {
        ProviderError::Protocol("could not serialize the prepared provider request".into())
    })
}

#[cfg(test)]
pub(crate) fn openai_responses_bytes_for_test(
    request: &crate::request::PreparedModelRequest,
) -> Result<Vec<u8>, ProviderError> {
    let source = test_state_source_for_request(request, ProviderProtocol::OpenAiResponses);
    serialize_openai_responses(
        request,
        &source,
        test_contract_for_request(request, ProviderProtocol::OpenAiResponses),
        None,
        None,
    )
}

#[cfg(test)]
pub(crate) fn openai_responses_bytes_with_options_for_test(
    request: &crate::request::PreparedModelRequest,
    options: &OpenAiResponsesRequestOptions,
) -> Result<Vec<u8>, ProviderError> {
    let source = test_state_source_for_request(request, ProviderProtocol::OpenAiResponses);
    serialize_openai_responses(
        request,
        &source,
        test_contract_for_request(request, ProviderProtocol::OpenAiResponses),
        Some(options),
        None,
    )
}

const ANTHROPIC_MAX_TOKENS: u32 = 16_384;

#[derive(Debug, Clone, Serialize)]
struct AnthropicMessagesRequest {
    #[serde(skip)]
    replay_invalidated: bool,
    #[serde(skip)]
    replay_bindings: Vec<(usize, String)>,
    model: String,
    max_tokens: u32,
    messages: Vec<AnthropicMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<Vec<AnthropicSystemBlock>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<AnthropicTool>>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<AnthropicOutputConfig>,
}

#[derive(Debug, Clone, Serialize)]
struct AnthropicMessage {
    role: String,
    content: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AnthropicContent {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
    },
    Image {
        source: AnthropicImageSource,
    },
}

#[derive(Debug, Clone, Serialize)]
struct AnthropicImageSource {
    #[serde(rename = "type")]
    source_type: &'static str,
    media_type: &'static str,
    data: String,
}

#[derive(Debug, Clone, Serialize)]
struct AnthropicSystemBlock {
    #[serde(rename = "type")]
    block_type: &'static str,
    text: String,
}

#[derive(Debug, Clone, Serialize)]
struct AnthropicTool {
    name: String,
    description: String,
    input_schema: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
struct AnthropicOutputConfig {
    effort: &'static str,
}

fn anthropic_messages_request(
    request: &crate::request::PreparedModelRequest,
    source: Option<&ProviderStateSourceV1>,
) -> Result<AnthropicMessagesRequest, ProviderError> {
    let mut system = Vec::new();
    let mut cursor = 0usize;
    while let Some(message) = request.messages.get(cursor) {
        if !matches!(message.role.as_str(), "system" | "developer") {
            break;
        }
        if message.tool_calls.is_some() || message.tool_call_id.is_some() {
            return Err(ProviderError::Protocol(
                "invalid tool metadata on Anthropic system message".into(),
            ));
        }
        system.push(AnthropicSystemBlock {
            block_type: "text",
            text: anthropic_text_content(message)?.to_string(),
        });
        cursor += 1;
    }

    let mut messages = Vec::new();
    let mut replay_valid = true;
    let mut replay_bindings = Vec::new();
    let leading_messages = cursor;
    while let Some(message) = request.messages.get(cursor) {
        match message.role.as_str() {
            "system" | "developer" => {
                return Err(ProviderError::Protocol(
                    "Anthropic system messages must precede conversation messages".into(),
                ));
            }
            "user" => {
                if message.tool_calls.is_some() || message.tool_call_id.is_some() {
                    return Err(ProviderError::Protocol(
                        "invalid tool metadata on Anthropic user message".into(),
                    ));
                }
                push_anthropic_message(&mut messages, "user", anthropic_user_content(message)?);
                cursor += 1;
            }
            "assistant" => {
                if message.tool_call_id.is_some() {
                    return Err(ProviderError::Protocol(
                        "invalid tool result identifier on Anthropic assistant message".into(),
                    ));
                }
                if let Some(source) = source {
                    if let Some(content) = crate::provider_replay::anthropic_replay(
                        message,
                        source,
                        &request.model,
                        None,
                        &mut replay_valid,
                    )? {
                        if let Some(expected) =
                            message.response_items.iter().find_map(|item| match item {
                                ProviderResponseItem::NativeContent {
                                    source: origin,
                                    model,
                                    prefix_sha256,
                                    ..
                                } if origin == source && model == &request.model => {
                                    Some(prefix_sha256.clone())
                                }
                                _ => None,
                            })
                        {
                            replay_bindings.push((messages.len(), expected));
                        }
                        messages.push(AnthropicMessage {
                            role: "assistant".into(),
                            content,
                        });
                        cursor += 1;
                        continue;
                    }
                }
                let text = anthropic_text_content(message)?;
                let calls = message.tool_calls.as_deref().unwrap_or_default();
                let mut content = Vec::new();
                if !text.is_empty() || calls.is_empty() {
                    content.push(AnthropicContent::Text {
                        text: text.to_string(),
                    });
                }
                for call in calls {
                    if call.call_type != "function" {
                        return Err(ProviderError::Protocol(
                            "Anthropic Messages supports function tool calls only".into(),
                        ));
                    }
                    let input: serde_json::Value = serde_json::from_str(&call.function.arguments)
                        .map_err(|_| {
                        ProviderError::Protocol(
                            "Anthropic tool-call arguments were not valid JSON".into(),
                        )
                    })?;
                    if !input.is_object() {
                        return Err(ProviderError::Protocol(
                            "Anthropic tool-call arguments must be a JSON object".into(),
                        ));
                    }
                    content.push(AnthropicContent::ToolUse {
                        id: call.id.clone(),
                        name: call.function.name.clone(),
                        input,
                    });
                }
                push_anthropic_message(&mut messages, "assistant", content);
                cursor += 1;
            }
            "tool" => {
                let mut content = Vec::new();
                while let Some(tool) = request
                    .messages
                    .get(cursor)
                    .filter(|message| message.role == "tool")
                {
                    if tool.tool_calls.is_some() {
                        return Err(ProviderError::Protocol(
                            "invalid nested tool call on Anthropic tool result".into(),
                        ));
                    }
                    let tool_use_id = tool.tool_call_id.clone().ok_or_else(|| {
                        ProviderError::Protocol("Anthropic tool result is missing call_id".into())
                    })?;
                    content.push(AnthropicContent::ToolResult {
                        tool_use_id,
                        content: anthropic_text_content(tool)?.to_string(),
                    });
                    cursor += 1;
                }
                push_anthropic_message(&mut messages, "user", content);
            }
            _ => {
                return Err(ProviderError::Protocol(
                    "unsupported Anthropic input message role".into(),
                ));
            }
        }
    }

    let inline_plan = request.inline_tool_plan.as_ref().filter(|plan| plan.active);
    if let Some(plan) = inline_plan {
        let missing_baseline_tool = plan.wire_tools.is_empty() && !plan.changes.is_empty();
        if missing_baseline_tool
            || (!plan.changes.is_empty()
                && !insert_anthropic_inline_tool_changes(
                    &mut messages,
                    &request.messages,
                    leading_messages,
                    &plan.changes,
                ))
        {
            let mut fallback = request.clone();
            if let Some(plan) = fallback.inline_tool_plan.as_mut() {
                plan.active = false;
            }
            return anthropic_messages_request(&fallback, source);
        }
    }
    let wire_tools = inline_plan
        .map(|plan| plan.wire_tools.as_slice())
        .unwrap_or(request.tools.as_slice());
    let tools = if wire_tools.is_empty() {
        None
    } else {
        Some(
            wire_tools
                .iter()
                .map(|tool| {
                    if tool.def_type != "function" {
                        return Err(ProviderError::Protocol(
                            "Anthropic Messages supports function tools only".into(),
                        ));
                    }
                    Ok(AnthropicTool {
                        name: tool.function.name.clone(),
                        description: tool.function.description.clone(),
                        input_schema: tool.function.parameters.clone(),
                    })
                })
                .collect::<Result<Vec<_>, ProviderError>>()?,
        )
    };
    let output_config = request
        .options
        .reasoning_effort
        .map(|effort| AnthropicOutputConfig {
            effort: match effort {
                ReasoningEffort::None | ReasoningEffort::Minimal | ReasoningEffort::Low => "low",
                ReasoningEffort::Medium => "medium",
                ReasoningEffort::High => "high",
                ReasoningEffort::XHigh | ReasoningEffort::Max => "max",
            },
        });
    Ok(AnthropicMessagesRequest {
        replay_invalidated: !replay_valid,
        replay_bindings,
        model: request.model.clone(),
        max_tokens: ANTHROPIC_MAX_TOKENS,
        messages,
        system: (!system.is_empty()).then_some(system),
        tools,
        stream: true,
        output_config,
    })
}

fn anthropic_user_content(message: &ChatMessage) -> Result<Vec<AnthropicContent>, ProviderError> {
    if let Some(text) = message.content.as_str() {
        return Ok(vec![AnthropicContent::Text {
            text: text.to_string(),
        }]);
    }
    Ok(message
        .content
        .blocks()
        .iter()
        .map(|block| match block {
            crate::image_content::ModelContentBlock::Text(text) => {
                AnthropicContent::Text { text: text.clone() }
            }
            crate::image_content::ModelContentBlock::Image(image) => AnthropicContent::Image {
                source: AnthropicImageSource {
                    source_type: "base64",
                    media_type: image.media_type(),
                    data: image.base64(),
                },
            },
        })
        .collect())
}

fn anthropic_text_content(message: &ChatMessage) -> Result<&str, ProviderError> {
    message.content.as_str().ok_or_else(|| {
        ProviderError::Protocol("anthropic_messages does not support non-text content".into())
    })
}

fn insert_anthropic_inline_tool_changes(
    messages: &mut Vec<AnthropicMessage>,
    chat_messages: &[ChatMessage],
    leading_messages: usize,
    changes: &[crate::anthropic_inline_tools::InlineToolChange],
) -> bool {
    let mut inserted = 0usize;
    for change in changes {
        let mapped = chat_anchor_to_anthropic_index(
            chat_messages,
            leading_messages,
            change.anchor_message_index,
        )
        .saturating_add(inserted);
        let Some(index) = next_valid_inline_system_index(messages, mapped) else {
            return false;
        };
        let content = inline_tool_change_content(change);
        if content.is_empty() {
            continue;
        }
        messages.insert(
            index,
            AnthropicMessage {
                role: "system".into(),
                content,
            },
        );
        inserted = inserted.saturating_add(1);
    }
    true
}

fn inline_tool_change_content(
    change: &crate::anthropic_inline_tools::InlineToolChange,
) -> Vec<serde_json::Value> {
    let mut content = Vec::new();
    for tool in &change.added_or_changed {
        content.push(serde_json::json!({
            "type": "tool_addition",
            "tool": {
                "type": "tool_definition",
                "definition": {
                    "name": tool.function.name,
                    "description": tool.function.description,
                    "input_schema": tool.function.parameters,
                }
            }
        }));
    }
    for name in &change.removed {
        content.push(serde_json::json!({
            "type": "tool_removal",
            "tool": {
                "type": "tool_reference",
                "name": name,
            }
        }));
    }
    content
}

fn chat_anchor_to_anthropic_index(
    chat_messages: &[ChatMessage],
    leading_messages: usize,
    anchor: usize,
) -> usize {
    let mut cursor = leading_messages;
    let mut anthropic = 0usize;
    let mut last_role: Option<&str> = None;
    let limit = anchor.min(chat_messages.len());
    while cursor < limit {
        match chat_messages[cursor].role.as_str() {
            "user" => {
                if last_role != Some("user") {
                    anthropic = anthropic.saturating_add(1);
                }
                last_role = Some("user");
                cursor += 1;
            }
            "assistant" => {
                if last_role != Some("assistant") {
                    anthropic = anthropic.saturating_add(1);
                }
                last_role = Some("assistant");
                cursor += 1;
            }
            "tool" => {
                while cursor < chat_messages.len() && chat_messages[cursor].role == "tool" {
                    cursor += 1;
                }
                if last_role != Some("user") {
                    anthropic = anthropic.saturating_add(1);
                }
                last_role = Some("user");
            }
            _ => {
                cursor += 1;
            }
        }
    }
    anthropic
}

fn next_valid_inline_system_index(messages: &[AnthropicMessage], start: usize) -> Option<usize> {
    let mut index = start.max(1);
    while index <= messages.len() {
        if inline_system_placement_ok(messages, index) {
            return Some(index);
        }
        index = index.saturating_add(1);
    }
    None
}

fn inline_system_placement_ok(messages: &[AnthropicMessage], index: usize) -> bool {
    if index == 0 || index > messages.len() {
        return false;
    }
    let previous = &messages[index - 1];
    if previous.role != "user" {
        return false;
    }
    if index < messages.len() && messages[index].role != "assistant" {
        return false;
    }
    if previous.role == "assistant" && assistant_paused_turn(previous) {
        return false;
    }
    if assistant_has_tool_use(previous) {
        return false;
    }
    true
}

fn assistant_paused_turn(message: &AnthropicMessage) -> bool {
    message.role == "assistant"
        && message.content.last().is_some_and(|block| {
            block.get("type").and_then(|value| value.as_str()) == Some("server_tool_result")
                || block.get("type").and_then(|value| value.as_str()) == Some("mcp_tool_result")
        })
}

fn assistant_has_tool_use(message: &AnthropicMessage) -> bool {
    message.role == "assistant"
        && message
            .content
            .iter()
            .any(|block| block.get("type").and_then(|value| value.as_str()) == Some("tool_use"))
}

fn push_anthropic_message(
    messages: &mut Vec<AnthropicMessage>,
    role: &str,
    content: Vec<AnthropicContent>,
) {
    let mut content = content
        .into_iter()
        .map(|block| serde_json::to_value(block).expect("typed Anthropic content serializes"))
        .collect::<Vec<_>>();
    if let Some(last) = messages.last_mut().filter(|message| message.role == role) {
        last.content.append(&mut content);
    } else {
        messages.push(AnthropicMessage {
            role: role.to_string(),
            content,
        });
    }
}

#[cfg(test)]
fn serialize_anthropic_messages(
    request: &crate::request::PreparedModelRequest,
) -> Result<Vec<u8>, ProviderError> {
    serialize_anthropic_messages_on_route(request, request.runtime_source.as_ref())
}

fn serialize_anthropic_messages_on_route(
    request: &crate::request::PreparedModelRequest,
    source: Option<&ProviderStateSourceV1>,
) -> Result<Vec<u8>, ProviderError> {
    let native = anthropic_messages_request(request, source)?;
    let bytes = serde_json::to_vec(&native)
        .map_err(|_| ProviderError::Protocol("native serialization failed".into()))?;
    let filter = crate::provider_filter::current();
    crate::provider_replay::prepare_outbound(
        &bytes,
        &crate::provider_replay::ReplayBindings {
            messages: native.replay_bindings,
            ..Default::default()
        },
        &filter,
    )
    .map(|(bytes, _)| bytes)
}

#[cfg(test)]
pub(crate) fn anthropic_messages_bytes_for_test(
    request: &crate::request::PreparedModelRequest,
) -> Result<Vec<u8>, ProviderError> {
    serialize_anthropic_messages(request)
}

#[cfg(test)]
pub(crate) fn chat_completions_json_for_test(
    request: &crate::request::PreparedModelRequest,
) -> serde_json::Value {
    let source = test_state_source_for_request(request, ProviderProtocol::ChatCompletions);
    serde_json::to_value(
        chat_completions_request(
            request,
            &source,
            test_contract_for_request(request, ProviderProtocol::ChatCompletions),
        )
        .unwrap(),
    )
    .unwrap()
}

#[cfg(test)]
pub(crate) fn chat_completions_bytes_for_test(
    request: &crate::request::PreparedModelRequest,
) -> Vec<u8> {
    let source = test_state_source_for_request(request, ProviderProtocol::ChatCompletions);
    serialize_chat_completions(
        request,
        &source,
        test_contract_for_request(request, ProviderProtocol::ChatCompletions),
    )
    .unwrap()
}

#[cfg(test)]
fn test_contract_for_request(
    request: &crate::request::PreparedModelRequest,
    protocol: ProviderProtocol,
) -> Option<crate::provider_contract::FirstPartyContract> {
    let base_url = match request.provider.as_str() {
        "openai" | "openai-chatgpt" => "https://api.openai.com/v1",
        "openai-codex" => "https://chatgpt.com/backend-api/codex",
        "mimo" => "https://api.xiaomimimo.com/v1",
        "deepseek" => "https://api.deepseek.com/v1",
        "xai" => "https://api.x.ai/v1",
        _ => return None,
    };
    let provider = crate::config::ProviderConfig {
        google: None,
        tool_schema_policy: Default::default(),
        base_url: base_url.into(),
        api_key: String::new(),
        protocol,
        prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
        models: vec![request.model.clone()],
        timeout: crate::config::ProviderTimeoutConfig::default(),
    };
    crate::provider_contract::resolve(&request.provider, &provider, &request.model)
}

#[cfg(test)]
fn test_state_source_for_request(
    request: &crate::request::PreparedModelRequest,
    protocol: ProviderProtocol,
) -> ProviderStateSourceV1 {
    ProviderStateSourceV1::for_test(request.provider.clone(), protocol)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_default_and_wire_name_are_stable() {
        #[derive(Deserialize)]
        struct Wrapper {
            protocol: ProviderProtocol,
        }

        assert_eq!(
            ProviderProtocol::default(),
            ProviderProtocol::ChatCompletions
        );
        assert_eq!(ProviderProtocol::default().label(), "chat_completions");
        assert_eq!(
            toml::from_str::<Wrapper>("protocol = \"chat_completions\"")
                .unwrap()
                .protocol,
            ProviderProtocol::ChatCompletions
        );
        assert_eq!(
            toml::from_str::<Wrapper>("protocol = \"openai_responses\"")
                .unwrap()
                .protocol,
            ProviderProtocol::OpenAiResponses
        );
        assert_eq!(
            toml::from_str::<Wrapper>("protocol = \"anthropic_messages\"")
                .unwrap()
                .protocol,
            ProviderProtocol::AnthropicMessages
        );
        assert!(toml::from_str::<Wrapper>("protocol = \"responses\"").is_err());
    }

    fn allowlisted_headers(
        protocol: ProviderProtocol,
        credential_present: bool,
    ) -> Vec<(&'static str, &'static str)> {
        let mut headers = vec![("content-type", "application/json")];
        if credential_present {
            match protocol {
                ProviderProtocol::GoogleGenerateContent => {
                    headers.push(("x-goog-api-key", "present"))
                }
                ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
                    headers.push(("authorization", "present"))
                }
                ProviderProtocol::AnthropicMessages => {
                    headers.push(("anthropic-version", "2023-06-01"));
                    headers.push(("x-api-key", "present"));
                }
            }
        }
        headers
    }

    #[test]
    fn catalog_request_snapshots_cover_every_template_without_secrets() {
        let secret = "synthetic-secret-do-not-record";
        let mut seen = std::collections::BTreeSet::new();
        let mut ready = 0usize;
        let mut unavailable = 0usize;
        for template in crate::provider_templates::ALL {
            assert!(
                seen.insert(template.id),
                "duplicate template {}",
                template.id
            );
            let Some(adapter) = template.availability.adapter() else {
                assert!(!template.is_installable(), "{}", template.id);
                assert!(!template.availability.reason().is_empty());
                unavailable += 1;
                continue;
            };
            ready += 1;
            let protocol = adapter.protocol();
            for (kind, label) in [
                (crate::request::RequestKind::MainTurn, "initial"),
                (crate::request::RequestKind::ToolContinuation, "tool"),
                (crate::request::RequestKind::ContextCheckpoint, "checkpoint"),
            ] {
                for effort in [
                    None,
                    Some(crate::config::ReasoningEffort::None),
                    Some(crate::config::ReasoningEffort::High),
                ] {
                    let options = crate::agent::client::ChatRequestOptions {
                        reasoning_effort: effort,
                        ..crate::agent::client::ChatRequestOptions::default()
                    };
                    let request = crate::request::PreparedModelRequest::new(
                        kind,
                        template.provider_id,
                        template.starter_model.unwrap_or("snapshot-model"),
                        vec![crate::agent::client::ChatMessage {
                            role: "user".into(),
                            content: crate::image_content::ModelContent::text("snapshot"),
                            tool_calls: None,
                            tool_call_id: None,
                            response_items: Vec::new(),
                        }],
                        Vec::new(),
                        options,
                    );
                    let source = crate::agent::stream::ProviderStateSourceV1::for_test(
                        template.provider_id,
                        protocol,
                    );
                    let prepared = protocol
                        .adapter()
                        .prepare(&request, &source, None, None, None)
                        .unwrap_or_else(|error| {
                            panic!("{} {label} {effort:?} failed: {error}", template.id)
                        });
                    let body = String::from_utf8_lossy(&prepared.body);
                    assert!(!prepared.body.is_empty(), "{}", template.id);
                    assert!(!body.contains(secret), "{}", template.id);
                    let headers = allowlisted_headers(protocol, true);
                    let rendered = format!("{headers:?}");
                    assert!(!rendered.contains(secret));
                    assert!(rendered.contains("content-type"));
                    assert!(!rendered.contains("Bearer"));
                }
            }
        }
        assert_eq!(seen.len(), crate::provider_templates::ALL.len());
        assert!(ready > 0 && unavailable > 0);
        let custom = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "custom-endpoint",
            "custom-model",
            vec![crate::agent::client::ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text("snapshot"),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            }],
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );
        let source = crate::agent::stream::ProviderStateSourceV1::for_test(
            "custom-endpoint",
            ProviderProtocol::ChatCompletions,
        );
        let prepared = ProviderProtocol::ChatCompletions
            .adapter()
            .prepare(&custom, &source, None, None, None)
            .unwrap();
        assert!(!prepared.body.is_empty());
        assert!(!String::from_utf8_lossy(&prepared.body).contains(secret));
    }

    #[test]
    fn chat_completions_request_maps_typed_image_content() {
        let image = crate::image_content::normalize_rgba(1, 1, vec![10, 20, 30, 255]).unwrap();
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "local",
            "vision-model",
            vec![ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::multimodal("inspect", &[image]),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            }],
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );
        let value: serde_json::Value =
            serde_json::from_slice(&chat_completions_bytes_for_test(&request)).unwrap();
        assert_eq!(value["messages"][0]["content"][0]["type"], "text");
        assert_eq!(value["messages"][0]["content"][0]["text"], "inspect");
        assert_eq!(value["messages"][0]["content"][1]["type"], "image_url");
        assert!(value["messages"][0]["content"][1]["image_url"]["url"]
            .as_str()
            .is_some_and(|url| url.starts_with("data:image/png;base64,")));
    }

    #[test]
    fn anthropic_request_maps_system_tools_results_and_effort_exactly() {
        let calls = vec![
            crate::agent::client::ToolCallMsg {
                id: "call-1".into(),
                call_type: "function".into(),
                function: crate::agent::client::FunctionCall {
                    arguments_retrieved_spans: Vec::new(),
                    name: "read_file".into(),
                    arguments: "{\"path\":\"a\"}".into(),
                },
            },
            crate::agent::client::ToolCallMsg {
                id: "call-2".into(),
                call_type: "function".into(),
                function: crate::agent::client::FunctionCall {
                    arguments_retrieved_spans: Vec::new(),
                    name: "read_file".into(),
                    arguments: "{\"path\":\"b\"}".into(),
                },
            },
        ];
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "anthropic",
            "claude-test",
            vec![
                ChatMessage {
                    role: "system".into(),
                    content: crate::image_content::ModelContent::text("rules"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "user".into(),
                    content: crate::image_content::ModelContent::text("read"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "assistant".into(),
                    content: crate::image_content::ModelContent::text("checking"),
                    tool_calls: Some(calls),
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "tool".into(),
                    content: crate::image_content::ModelContent::text("A"),
                    tool_calls: None,
                    tool_call_id: Some("call-1".into()),
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "tool".into(),
                    content: crate::image_content::ModelContent::text("B"),
                    tool_calls: None,
                    tool_call_id: Some("call-2".into()),
                    response_items: Vec::new(),
                },
            ],
            vec![ToolDef {
                def_type: "function".into(),
                function: crate::agent::client::ToolFunction {
                    name: "read_file".into(),
                    description: "Read a file".into(),
                    parameters: serde_json::json!({"type":"object"}),
                },
            }],
            crate::agent::client::ChatRequestOptions {
                reasoning_effort: Some(ReasoningEffort::Minimal),
                reasoning_request_format: None,
                reasoning_stream_field: None,
                tool_call_format: None,
            },
        );

        assert_eq!(
            anthropic_messages_bytes_for_test(&request).unwrap(),
            br#"{"model":"claude-test","max_tokens":16384,"messages":[{"role":"user","content":[{"type":"text","text":"read"}]},{"role":"assistant","content":[{"type":"text","text":"checking"},{"type":"tool_use","id":"call-1","name":"read_file","input":{"path":"a"}},{"type":"tool_use","id":"call-2","name":"read_file","input":{"path":"b"}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"call-1","content":"A"},{"type":"tool_result","tool_use_id":"call-2","content":"B"}]}],"system":[{"type":"text","text":"rules"}],"tools":[{"name":"read_file","description":"Read a file","input_schema":{"type":"object"}}],"stream":true,"output_config":{"effort":"low"}}"#
        );
    }

    fn inline_chat(role: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: role.into(),
            content: crate::image_content::ModelContent::text(text),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        }
    }

    fn inline_tool_result(id: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: "tool".into(),
            content: crate::image_content::ModelContent::text(text),
            tool_calls: None,
            tool_call_id: Some(id.into()),
            response_items: Vec::new(),
        }
    }

    fn inline_tool(name: &str, description: &str) -> ToolDef {
        ToolDef {
            def_type: "function".into(),
            function: crate::agent::client::ToolFunction {
                name: name.into(),
                description: description.into(),
                parameters: serde_json::json!({"type":"object"}),
            },
        }
    }

    fn inline_request(
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDef>,
    ) -> crate::request::PreparedModelRequest {
        crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "anthropic",
            "claude-opus-5-6",
            messages,
            tools,
            crate::agent::client::ChatRequestOptions::default(),
        )
    }

    #[test]
    fn anthropic_inline_mcp_activation_keeps_tools_and_inserts_tool_addition() {
        let session = uuid::Uuid::from_u128(101);
        let baseline = vec![inline_tool("search_mcp_tools", "Search MCP tools")];
        let mut first = inline_request(
            vec![
                inline_chat("system", "rules"),
                inline_chat("user", "find echo"),
            ],
            baseline.clone(),
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let first_bytes = anthropic_messages_bytes_for_test(&first).unwrap();
        let first_value: serde_json::Value = serde_json::from_slice(&first_bytes).unwrap();

        let search_call = crate::agent::client::ToolCallMsg {
            id: "call-search".into(),
            call_type: "function".into(),
            function: crate::agent::client::FunctionCall {
                arguments_retrieved_spans: Vec::new(),
                name: "search_mcp_tools".into(),
                arguments: "{\"query\":\"echo\"}".into(),
            },
        };
        let mut second = inline_request(
            vec![
                inline_chat("system", "rules"),
                inline_chat("user", "find echo"),
                ChatMessage {
                    role: "assistant".into(),
                    content: crate::image_content::ModelContent::text(""),
                    tool_calls: Some(vec![search_call]),
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                inline_tool_result("call-search", "mcp__fake__echo"),
            ],
            vec![
                inline_tool("search_mcp_tools", "Search MCP tools"),
                inline_tool("mcp__fake__echo", "Echo text"),
            ],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let second_bytes = anthropic_messages_bytes_for_test(&second).unwrap();
        let second_value: serde_json::Value = serde_json::from_slice(&second_bytes).unwrap();
        assert_eq!(second_value["tools"], first_value["tools"]);
        let messages = second_value["messages"].as_array().unwrap();
        let system_index = messages
            .iter()
            .position(|message| message["role"] == "system")
            .expect("inline tool change is a mid-conversation system message");
        assert!(system_index > 0);
        assert_eq!(messages[system_index - 1]["role"], "user");
        assert_eq!(
            messages[system_index - 1]["content"][0]["type"],
            "tool_result"
        );
        assert_eq!(
            messages[system_index]["content"][0]["type"],
            "tool_addition"
        );
        assert_eq!(
            messages[system_index]["content"][0]["tool"]["type"],
            "tool_definition"
        );
        assert_eq!(
            messages[system_index]["content"][0]["tool"]["definition"]["name"],
            "mcp__fake__echo"
        );
        assert_eq!(
            messages[system_index]["content"][0]["tool"]["definition"]["description"],
            "Echo text"
        );
        assert_eq!(
            messages[system_index]["content"][0]["tool"]["definition"]["input_schema"]["type"],
            "object"
        );
        assert_ne!(messages[0]["role"], "system");
    }

    #[test]
    fn anthropic_inline_mode_off_keeps_request_bytes_identical() {
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "anthropic",
            "claude-test",
            vec![inline_chat("user", "hello")],
            vec![inline_tool("read_file", "Read a file")],
            crate::agent::client::ChatRequestOptions::default(),
        );
        let before = anthropic_messages_bytes_for_test(&request).unwrap();
        let mut prepared = request.clone();
        crate::anthropic_inline_tools::apply_to_request(
            &mut prepared,
            ProviderProtocol::AnthropicMessages,
            None,
            uuid::Uuid::from_u128(102),
        );
        assert!(!crate::anthropic_inline_tools::header_active(&prepared));
        assert_eq!(
            anthropic_messages_bytes_for_test(&prepared).unwrap(),
            before
        );
    }

    #[test]
    fn anthropic_inline_schema_change_emits_new_tool_addition() {
        let session = uuid::Uuid::from_u128(103);
        let mut first = inline_request(
            vec![inline_chat("user", "hi")],
            vec![
                inline_tool("read_file", "Read a file"),
                inline_tool("mcp__fake__echo", "Echo text"),
            ],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let mut changed = inline_tool("mcp__fake__echo", "Echo text twice");
        changed.function.parameters =
            serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}});
        let mut second = inline_request(
            vec![
                inline_chat("user", "hi"),
                inline_chat("assistant", "ok"),
                inline_chat("user", "again"),
            ],
            vec![inline_tool("read_file", "Read a file"), changed],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let value: serde_json::Value =
            serde_json::from_slice(&anthropic_messages_bytes_for_test(&second).unwrap()).unwrap();
        assert_eq!(value["tools"][1]["description"], "Echo text");
        let messages = value["messages"].as_array().unwrap();
        let system = messages
            .iter()
            .find(|message| message["role"] == "system")
            .unwrap();
        assert_eq!(
            system["content"][0]["tool"]["definition"]["description"],
            "Echo text twice"
        );
        assert_eq!(
            system["content"][0]["tool"]["definition"]["input_schema"]["properties"]["text"]
                ["type"],
            "string"
        );
    }

    #[test]
    fn anthropic_inline_removed_mcp_tool_emits_tool_removal() {
        let session = uuid::Uuid::from_u128(104);
        let mut first = inline_request(
            vec![inline_chat("user", "hi")],
            vec![
                inline_tool("read_file", "Read a file"),
                inline_tool("mcp__fake__echo", "Echo text"),
            ],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let mut second = inline_request(
            vec![
                inline_chat("user", "hi"),
                inline_chat("assistant", "ok"),
                inline_chat("user", "again"),
            ],
            vec![inline_tool("read_file", "Read a file")],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let value: serde_json::Value =
            serde_json::from_slice(&anthropic_messages_bytes_for_test(&second).unwrap()).unwrap();
        assert_eq!(value["tools"].as_array().unwrap().len(), 2);
        let messages = value["messages"].as_array().unwrap();
        let system = messages
            .iter()
            .find(|message| message["role"] == "system")
            .unwrap();
        assert_eq!(system["content"][0]["type"], "tool_removal");
        assert_eq!(system["content"][0]["tool"]["type"], "tool_reference");
        assert_eq!(system["content"][0]["tool"]["name"], "mcp__fake__echo");
    }

    #[test]
    fn anthropic_inline_system_message_never_lands_between_tool_use_and_result() {
        let mut request = inline_request(
            vec![
                inline_chat("user", "read"),
                ChatMessage {
                    role: "assistant".into(),
                    content: crate::image_content::ModelContent::text(""),
                    tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                        id: "call-1".into(),
                        call_type: "function".into(),
                        function: crate::agent::client::FunctionCall {
                            arguments_retrieved_spans: Vec::new(),
                            name: "read_file".into(),
                            arguments: "{\"path\":\"a\"}".into(),
                        },
                    }]),
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                inline_tool_result("call-1", "A"),
            ],
            vec![
                inline_tool("read_file", "Read a file"),
                inline_tool("mcp__fake__echo", "Echo text"),
            ],
        );
        request.inline_tool_plan = Some(crate::anthropic_inline_tools::InlineToolPlan {
            active: true,
            wire_tools: vec![inline_tool("read_file", "Read a file")],
            changes: vec![crate::anthropic_inline_tools::InlineToolChange {
                anchor_message_index: 2,
                prefix_sha256: String::new(),
                added_or_changed: vec![inline_tool("mcp__fake__echo", "Echo text")],
                removed: Vec::new(),
            }],
        });
        let value: serde_json::Value =
            serde_json::from_slice(&anthropic_messages_bytes_for_test(&request).unwrap()).unwrap();
        let messages = value["messages"].as_array().unwrap();
        assert_ne!(messages[0]["role"], "system");
        for window in messages.windows(2) {
            if window[0]["role"] == "assistant"
                && window[0]["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|block| block["type"] == "tool_use")
            {
                assert_ne!(window[1]["role"], "system");
            }
        }
        let system_index = messages
            .iter()
            .position(|message| message["role"] == "system")
            .unwrap();
        assert!(system_index > 0);
        assert_eq!(messages[system_index - 1]["role"], "user");
    }

    #[test]
    fn anthropic_inline_builtin_change_sends_full_tools() {
        let session = uuid::Uuid::from_u128(105);
        let mut first = inline_request(
            vec![inline_chat("user", "hi")],
            vec![inline_tool("read_file", "Read a file")],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let mut second = inline_request(
            vec![inline_chat("user", "hi"), inline_chat("assistant", "ok")],
            vec![inline_tool("read_file", "Read a workspace file")],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let value: serde_json::Value =
            serde_json::from_slice(&anthropic_messages_bytes_for_test(&second).unwrap()).unwrap();
        assert_eq!(value["tools"][0]["description"], "Read a workspace file");
        assert!(value["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|message| message["role"] != "system"));
    }

    #[test]
    fn anthropic_inline_compaction_before_anchor_resets_wire_tools() {
        let session = uuid::Uuid::from_u128(106);
        let mut first = inline_request(
            vec![inline_chat("user", "find echo")],
            vec![inline_tool("search_mcp_tools", "Search MCP tools")],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut first,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let mut second = inline_request(
            vec![
                inline_chat("user", "find echo"),
                inline_chat("assistant", ""),
                inline_tool_result("call-search", "mcp__fake__echo"),
            ],
            vec![
                inline_tool("search_mcp_tools", "Search MCP tools"),
                inline_tool("mcp__fake__echo", "Echo text"),
            ],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut second,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let mut compacted = inline_request(
            vec![inline_chat("user", "compacted summary")],
            vec![
                inline_tool("search_mcp_tools", "Search MCP tools"),
                inline_tool("mcp__fake__echo", "Echo text"),
            ],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut compacted,
            ProviderProtocol::AnthropicMessages,
            None,
            session,
        );
        let value: serde_json::Value =
            serde_json::from_slice(&anthropic_messages_bytes_for_test(&compacted).unwrap())
                .unwrap();
        assert_eq!(value["tools"].as_array().unwrap().len(), 2);
        assert_eq!(value["tools"][1]["name"], "mcp__fake__echo");
        assert!(value["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|message| message["role"] != "system"));
    }

    #[test]
    fn chat_completions_bytes_ignore_anthropic_inline_plan() {
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "openai",
            "claude-opus-5-6",
            vec![inline_chat("user", "hello")],
            vec![inline_tool("read_file", "Read a file")],
            crate::agent::client::ChatRequestOptions::default(),
        );
        let before = chat_completions_json_for_test(&request);
        let mut prepared = request.clone();
        crate::anthropic_inline_tools::apply_to_request(
            &mut prepared,
            ProviderProtocol::ChatCompletions,
            Some(true),
            uuid::Uuid::from_u128(107),
        );
        assert_eq!(chat_completions_json_for_test(&prepared), before);
    }

    fn openai_inline_request(
        model: &str,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDef>,
    ) -> crate::request::PreparedModelRequest {
        crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "openai",
            model,
            messages,
            tools,
            crate::agent::client::ChatRequestOptions::default(),
        )
    }

    #[test]
    fn openai_additional_mcp_activation_keeps_tools_and_inserts_additional_tools() {
        let session = uuid::Uuid::from_u128(201);
        let baseline = vec![inline_tool("search_mcp_tools", "Search MCP tools")];
        let mut first = openai_inline_request(
            "gpt-5.6-sol",
            vec![
                inline_chat("system", "rules"),
                inline_chat("user", "find echo"),
            ],
            baseline.clone(),
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut first,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let first_bytes = openai_responses_bytes_for_test(&first).unwrap();
        let first_value: serde_json::Value = serde_json::from_slice(&first_bytes).unwrap();

        let search_call = crate::agent::client::ToolCallMsg {
            id: "call-search".into(),
            call_type: "function".into(),
            function: crate::agent::client::FunctionCall {
                arguments_retrieved_spans: Vec::new(),
                name: "search_mcp_tools".into(),
                arguments: "{\"query\":\"echo\"}".into(),
            },
        };
        let mut second = openai_inline_request(
            "gpt-5.6-sol",
            vec![
                inline_chat("system", "rules"),
                inline_chat("user", "find echo"),
                ChatMessage {
                    role: "assistant".into(),
                    content: crate::image_content::ModelContent::text(""),
                    tool_calls: Some(vec![search_call]),
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                inline_tool_result("call-search", "mcp__fake__echo"),
            ],
            vec![
                inline_tool("search_mcp_tools", "Search MCP tools"),
                inline_tool("mcp__fake__echo", "Echo text"),
            ],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut second,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let second_bytes = openai_responses_bytes_for_test(&second).unwrap();
        let second_value: serde_json::Value = serde_json::from_slice(&second_bytes).unwrap();
        assert_eq!(second_value["tools"], first_value["tools"]);
        assert_eq!(
            second_value["input"][0], first_value["input"][0],
            "cached system prefix stays identical"
        );
        assert_eq!(second_value["input"][1], first_value["input"][1]);
        let input = second_value["input"].as_array().unwrap();
        let added = input
            .iter()
            .position(|item| item["type"] == "additional_tools")
            .expect("MCP activation appends additional_tools");
        assert_eq!(input[added]["role"], "developer");
        assert_eq!(input[added]["tools"][0]["name"], "mcp__fake__echo");
        assert_eq!(input[added]["tools"][0]["description"], "Echo text");
        assert_eq!(input[added - 1]["type"], "function_call_output");
        assert_eq!(second.tools.len(), 2);
        assert_eq!(second.tools[1].function.name, "mcp__fake__echo");
    }

    #[test]
    fn openai_additional_mode_off_keeps_request_bytes_identical() {
        let request = openai_inline_request(
            "gpt-5.3",
            vec![inline_chat("user", "hello")],
            vec![inline_tool("read_file", "Read a file")],
        );
        let before = openai_responses_bytes_for_test(&request).unwrap();
        let mut prepared = request.clone();
        crate::anthropic_inline_tools::apply_to_request(
            &mut prepared,
            ProviderProtocol::OpenAiResponses,
            None,
            uuid::Uuid::from_u128(202),
        );
        assert!(!crate::anthropic_inline_tools::openai_additional_tools_active(&prepared));
        assert_eq!(openai_responses_bytes_for_test(&prepared).unwrap(), before);
    }

    #[test]
    fn openai_additional_baseline_schema_change_sends_full_tools() {
        let session = uuid::Uuid::from_u128(203);
        let mut first = openai_inline_request(
            "gpt-5.6-sol",
            vec![inline_chat("user", "hi")],
            vec![
                inline_tool("read_file", "Read a file"),
                inline_tool("mcp__fake__echo", "Echo text"),
            ],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut first,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let mut changed = inline_tool("mcp__fake__echo", "Echo text twice");
        changed.function.parameters =
            serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}});
        let mut second = openai_inline_request(
            "gpt-5.6-sol",
            vec![
                inline_chat("user", "hi"),
                inline_chat("assistant", "ok"),
                inline_chat("user", "again"),
            ],
            vec![inline_tool("read_file", "Read a file"), changed],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut second,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let value: serde_json::Value =
            serde_json::from_slice(&openai_responses_bytes_for_test(&second).unwrap()).unwrap();
        assert_eq!(value["tools"][1]["description"], "Echo text twice");
        assert!(value["input"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["type"] != "additional_tools"));
    }

    #[test]
    fn openai_additional_removed_mcp_tool_sends_full_tools() {
        let session = uuid::Uuid::from_u128(204);
        let mut first = openai_inline_request(
            "gpt-5.6-sol",
            vec![inline_chat("user", "hi")],
            vec![
                inline_tool("read_file", "Read a file"),
                inline_tool("mcp__fake__echo", "Echo text"),
            ],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut first,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let mut second = openai_inline_request(
            "gpt-5.6-sol",
            vec![
                inline_chat("user", "hi"),
                inline_chat("assistant", "ok"),
                inline_chat("user", "again"),
            ],
            vec![inline_tool("read_file", "Read a file")],
        );
        crate::anthropic_inline_tools::apply_to_request(
            &mut second,
            ProviderProtocol::OpenAiResponses,
            None,
            session,
        );
        let value: serde_json::Value =
            serde_json::from_slice(&openai_responses_bytes_for_test(&second).unwrap()).unwrap();
        assert_eq!(value["tools"].as_array().unwrap().len(), 1);
        assert!(value["input"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["type"] != "additional_tools"));
    }

    #[test]
    fn chat_completions_bytes_ignore_openai_additional_plan() {
        let request = openai_inline_request(
            "gpt-5.6-sol",
            vec![inline_chat("user", "hello")],
            vec![inline_tool("read_file", "Read a file")],
        );
        let before = chat_completions_json_for_test(&request);
        let mut prepared = request.clone();
        crate::anthropic_inline_tools::apply_to_request(
            &mut prepared,
            ProviderProtocol::ChatCompletions,
            Some(true),
            uuid::Uuid::from_u128(205),
        );
        prepared
            .tools
            .push(inline_tool("mcp__fake__echo", "Echo text"));
        prepared.inline_tool_plan = None;
        crate::anthropic_inline_tools::apply_to_request(
            &mut prepared,
            ProviderProtocol::ChatCompletions,
            Some(true),
            uuid::Uuid::from_u128(205),
        );
        let after = chat_completions_json_for_test(&prepared);
        assert_ne!(after, before);
        assert_eq!(after["tools"].as_array().unwrap().len(), 2);
        assert!(!prepared.inline_tool_plan.as_ref().unwrap().active);
    }

    #[test]
    fn anthropic_request_maps_images_and_rejects_non_object_tool_input() {
        let image = crate::image_content::normalize_rgba(1, 1, vec![1, 2, 3, 255]).unwrap();
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "anthropic",
            "claude-test",
            vec![ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::multimodal("inspect", &[image]),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            }],
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );
        let bytes = anthropic_messages_bytes_for_test(&request).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["messages"][0]["content"][0]["text"], "inspect");
        assert_eq!(
            value["messages"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        assert!(value["messages"][0]["content"][1]["source"]["data"]
            .as_str()
            .is_some_and(|data| !data.is_empty()));

        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::ToolContinuation,
            "anthropic",
            "claude-test",
            vec![ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text(String::new()),
                tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                    id: "call".into(),
                    call_type: "function".into(),
                    function: crate::agent::client::FunctionCall {
                        arguments_retrieved_spans: Vec::new(),
                        name: "tool".into(),
                        arguments: "[]".into(),
                    },
                }]),
                tool_call_id: None,
                response_items: Vec::new(),
            }],
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );
        assert!(matches!(
            anthropic_messages_bytes_for_test(&request),
            Err(ProviderError::Protocol(_))
        ));
    }

    #[test]
    fn anthropic_decoder_maps_lifecycle_reasoning_text_tools_and_cached_usage() {
        let input = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg-secret\",\"content\":[],\"usage\":{\"input_tokens\":10,\"output_tokens\":1,\"cache_creation_input_tokens\":2,\"cache_read_input_tokens\":3}}}\n\n",
            "event: ping\ndata: {\"type\":\"ping\"}\n\n",
            "event: future_event\ndata: {\"type\":\"future_event\",\"payload\":\"ignored\"}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"why\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"secret-signature\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"answer\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu-1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"a\\\"}\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":8}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        let mut decoder = AnthropicMessagesDecoder::new();
        let mut events = Vec::new();
        for byte in input.as_bytes() {
            events.extend(decoder.push(&[*byte]).unwrap());
        }
        events.extend(decoder.finish().unwrap());

        assert_eq!(
            events,
            vec![
                ProviderEvent::Reasoning("why".into()),
                ProviderEvent::Text("answer".into()),
                ProviderEvent::ToolCallStart {
                    index: 2,
                    id: "toolu-1".into(),
                    name: "read_file".into(),
                },
                ProviderEvent::ToolCallArg {
                    index: 2,
                    arg: "{\"path\":".into(),
                },
                ProviderEvent::ToolCallArg {
                    index: 2,
                    arg: "\"a\"}".into(),
                },
                ProviderEvent::Finish {
                    reason: FinishReason::ToolCalls,
                    usage: Some(UsageInfo {
                        prompt_tokens: 15,
                        completion_tokens: 8,
                        total_tokens: 23,
                        cached_prompt_tokens: Some(3),
                        cache_write_tokens: Some(2),
                        reasoning_tokens: None,
                        response_metadata: None,
                        cache_usage_override: None,
                    }),
                },
                ProviderEvent::Done,
            ]
        );
        let usage = events
            .iter()
            .find_map(|event| match event {
                ProviderEvent::Finish {
                    usage: Some(usage), ..
                } => Some(usage),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            usage.cache_usage(),
            crate::agent::stream::CacheUsage::new(
                crate::agent::stream::CacheCount::Reported(3),
                crate::agent::stream::CacheCount::Reported(2),
                crate::agent::stream::CacheCount::Derived(12),
            )
        );
    }

    #[test]
    fn anthropic_decoder_has_safe_errors_and_bounded_known_events() {
        for event in [
            r#"{"type":"error","error":{"message":"sentinel-provider-body"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"refusal_delta","refusal":"sentinel-provider-body"}}"#,
        ] {
            let mut decoder = AnthropicMessagesDecoder::new();
            let error = if event.contains("content_block_delta") {
                decoder
                    .push(b"data: {\"type\":\"message_start\",\"message\":{\"content\":[],\"usage\":{\"input_tokens\":1}}}\n\n")
                    .unwrap();
                decoder
                    .push(b"data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n")
                    .unwrap();
                decoder
                    .push(format!("data: {event}\n\n").as_bytes())
                    .unwrap_err()
            } else {
                decoder
                    .push(format!("data: {event}\n\n").as_bytes())
                    .unwrap_err()
            };
            assert!(matches!(
                error,
                ProviderError::ResponseFailed | ProviderError::ResponseRefused
            ));
            assert!(!error.to_string().contains("sentinel-provider-body"));
        }

        let mut oversized = AnthropicMessagesDecoder::with_event_limit(8);
        assert_eq!(
            oversized.push(b"data: 123456789"),
            Err(ProviderError::EventTooLarge { limit: 8 })
        );
    }

    #[test]
    fn anthropic_decoder_preserves_multiple_tool_blocks_and_initial_input() {
        let input = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"content\":[],\"usage\":{\"input_tokens\":1}}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"one\",\"name\":\"first\",\"input\":{\"value\":1}}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"two\",\"name\":\"second\",\"input\":{}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"value\\\":2}\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":2}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let mut decoder = AnthropicMessagesDecoder::new();
        let mut assembler = crate::agent::stream::AssistantTurnAssembler::new();
        for byte in input.as_bytes() {
            for event in decoder.push(&[*byte]).unwrap() {
                assembler.push(&event).unwrap();
            }
        }
        for event in decoder.finish().unwrap() {
            assembler.push(&event).unwrap();
        }
        let turn = assembler.finish().unwrap();

        assert_eq!(turn.tool_calls.len(), 2);
        assert_eq!(turn.tool_calls[0].id, "one");
        assert_eq!(turn.tool_calls[0].arguments, "{\"value\":1}");
        assert_eq!(turn.tool_calls[1].id, "two");
        assert_eq!(turn.tool_calls[1].arguments, "{\"value\":2}");
    }

    #[test]
    fn anthropic_decoder_rejects_malformed_mismatched_and_premature_lifecycle() {
        let mut malformed = AnthropicMessagesDecoder::new();
        assert!(matches!(
            malformed.push(b"data: {bad}\n\n"),
            Err(ProviderError::MalformedData(_))
        ));

        let mut mismatched = AnthropicMessagesDecoder::new();
        mismatched
            .push(b"data: {\"type\":\"message_start\",\"message\":{\"content\":[],\"usage\":{\"input_tokens\":1}}}\n\n")
            .unwrap();
        mismatched
            .push(b"data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n")
            .unwrap();
        assert!(matches!(
            mismatched.push(b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n"),
            Err(ProviderError::Protocol(_))
        ));

        let mut premature = AnthropicMessagesDecoder::new();
        premature
            .push(b"data: {\"type\":\"message_start\",\"message\":{\"content\":[],\"usage\":{\"input_tokens\":1}}}\n\n")
            .unwrap();
        assert_eq!(
            premature.push(b"data: {\"type\":\"message_stop\"}\n\n"),
            Err(ProviderError::PrematureEof)
        );
    }

    #[test]
    fn responses_request_maps_text_tools_reasoning_and_tool_replay_exactly() {
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "openai",
            "gpt-5.6-sol",
            vec![
                ChatMessage {
                    role: "system".into(),
                    content: crate::image_content::ModelContent::text("rules"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "user".into(),
                    content: crate::image_content::ModelContent::text("read it"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "assistant".into(),
                    content: crate::image_content::ModelContent::text(String::new()),
                    tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                        id: "call-1".into(),
                        call_type: "function".into(),
                        function: crate::agent::client::FunctionCall {
                            arguments_retrieved_spans: Vec::new(),
                            name: "read_file".into(),
                            arguments: "{\"path\":\"input.txt\"}".into(),
                        },
                    }]),
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "tool".into(),
                    content: crate::image_content::ModelContent::text("hello"),
                    tool_calls: None,
                    tool_call_id: Some("call-1".into()),
                    response_items: Vec::new(),
                },
            ],
            vec![ToolDef {
                def_type: "function".into(),
                function: crate::agent::client::ToolFunction {
                    name: "read_file".into(),
                    description: "Read a file".into(),
                    parameters: serde_json::json!({"type":"object"}),
                },
            }],
            crate::agent::client::ChatRequestOptions {
                reasoning_effort: Some(ReasoningEffort::High),
                reasoning_request_format: None,
                reasoning_stream_field: None,
                tool_call_format: None,
            },
        );

        assert_eq!(
            openai_responses_bytes_for_test(&request).unwrap(),
            br#"{"model":"gpt-5.6-sol","input":[{"role":"system","content":"rules"},{"role":"user","content":"read it"},{"type":"function_call","call_id":"call-1","name":"read_file","arguments":"{\"path\":\"input.txt\"}"},{"type":"function_call_output","call_id":"call-1","output":"hello"}],"tools":[{"type":"function","name":"read_file","description":"Read a file","parameters":{"type":"object"},"strict":false}],"stream":true,"reasoning":{"effort":"high"},"include":["reasoning.encrypted_content"],"store":false}"#
        );
        let capped = OpenAiResponsesRequestOptions::capped(Some(
            crate::agent::client::OpenAiServiceTier::Default,
        ));
        assert_eq!(
            openai_responses_bytes_with_options_for_test(&request, &capped).unwrap(),
            br#"{"model":"gpt-5.6-sol","input":[{"role":"system","content":"rules"},{"role":"user","content":"read it"},{"type":"function_call","call_id":"call-1","name":"read_file","arguments":"{\"path\":\"input.txt\"}"},{"type":"function_call_output","call_id":"call-1","output":"hello"}],"tools":[{"type":"function","name":"read_file","description":"Read a file","parameters":{"type":"object"},"strict":false}],"stream":true,"reasoning":{"effort":"high"},"include":["reasoning.encrypted_content"],"max_output_tokens":8192,"store":false,"service_tier":"default"}"#
        );
    }

    #[test]
    fn xai_responses_request_keeps_encrypted_reasoning_for_the_next_turn() {
        let reasoning_item = serde_json::json!({
            "id": "rs_grok",
            "type": "reasoning",
            "summary": [],
            "encrypted_content": "opaque-grok-state",
            "status": "completed"
        });
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::ToolContinuation,
            "xai",
            "grok-4.7",
            vec![
                ChatMessage {
                    role: "user".into(),
                    content: crate::image_content::ModelContent::text("read it"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "assistant".into(),
                    content: crate::image_content::ModelContent::text(String::new()),
                    tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                        id: "call-1".into(),
                        call_type: "function".into(),
                        function: crate::agent::client::FunctionCall {
                            arguments_retrieved_spans: Vec::new(),
                            name: "read_file".into(),
                            arguments: "{\"path\":\"input.txt\"}".into(),
                        },
                    }]),
                    tool_call_id: None,
                    response_items: vec![
                        ProviderResponseItem::ResponsesOutput {
                            privacy_prefix_sha256: None,
                            source: ProviderStateSourceV1::for_test(
                                "xai",
                                ProviderProtocol::OpenAiResponses,
                            ),
                            output_index: 0,
                            item: reasoning_item.clone(),
                        },
                        ProviderResponseItem::ResponsesOutput {
                            privacy_prefix_sha256: None,
                            source: ProviderStateSourceV1::for_test(
                                "xai",
                                ProviderProtocol::OpenAiResponses,
                            ),
                            output_index: 1,
                            item: serde_json::json!({
                                "id": "fc_grok",
                                "type": "function_call",
                                "call_id": "call-1",
                                "name": "read_file",
                                "arguments": "{\"path\":\"input.txt\"}",
                                "status": "completed"
                            }),
                        },
                    ],
                },
                ChatMessage {
                    role: "tool".into(),
                    content: crate::image_content::ModelContent::text("hello"),
                    tool_calls: None,
                    tool_call_id: Some("call-1".into()),
                    response_items: Vec::new(),
                },
            ],
            Vec::new(),
            crate::agent::client::ChatRequestOptions {
                reasoning_effort: Some(ReasoningEffort::High),
                reasoning_request_format: None,
                reasoning_stream_field: None,
                tool_call_format: None,
            },
        );
        let bytes = openai_responses_bytes_for_test(&request).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["model"], "grok-4.7");
        assert_eq!(body["store"], false);
        assert_eq!(
            body["include"],
            serde_json::json!(["reasoning.encrypted_content", "no_inline_citations"])
        );
        assert_eq!(body["reasoning"]["effort"], "high");
        assert!(body.get("service_tier").is_none());
        assert!(reasoning_item.get("status").is_some());
        let mut sent_reasoning = reasoning_item.clone();
        sent_reasoning.as_object_mut().unwrap().remove("status");
        assert_eq!(body["input"][1], sent_reasoning);
        assert_eq!(body["input"][2]["type"], "function_call");
        assert_eq!(body["input"][2]["call_id"], "call-1");
        assert_eq!(body["input"][3]["output"], "hello");

        let mut disabled = request;
        disabled.options.reasoning_effort = Some(ReasoningEffort::None);
        assert!(openai_responses_bytes_for_test(&disabled).is_err());

        let mut older = disabled;
        older.model = "grok-4.5".into();
        older.options.reasoning_effort = Some(ReasoningEffort::XHigh);
        let older_body: serde_json::Value =
            serde_json::from_slice(&openai_responses_bytes_for_test(&older).unwrap()).unwrap();
        assert_eq!(older_body["reasoning"]["effort"], "high");
        assert_eq!(older_body["store"], false);
    }

    #[test]
    fn xai_responses_replay_drops_output_status_and_types_reasoning_text() {
        let stored = serde_json::json!({
            "id": "rs_grok",
            "type": "reasoning",
            "summary": [],
            "encrypted_content": "opaque-grok-state",
            "status": "completed",
            "content": [{"text": "looked at the file"}]
        });
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::ToolContinuation,
            "xai",
            "grok-4.7",
            vec![ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text(String::new()),
                tool_calls: None,
                tool_call_id: None,
                response_items: vec![ProviderResponseItem::ResponsesOutput {
                    privacy_prefix_sha256: None,
                    source: ProviderStateSourceV1::for_test(
                        "xai",
                        ProviderProtocol::OpenAiResponses,
                    ),
                    output_index: 0,
                    item: stored.clone(),
                }],
            }],
            Vec::new(),
            crate::agent::client::ChatRequestOptions {
                reasoning_effort: Some(ReasoningEffort::High),
                reasoning_request_format: None,
                reasoning_stream_field: None,
                tool_call_format: None,
            },
        );
        let body: serde_json::Value =
            serde_json::from_slice(&openai_responses_bytes_for_test(&request).unwrap()).unwrap();
        let sent = &body["input"][0];
        assert!(sent.get("status").is_none());
        assert_eq!(sent["id"], "rs_grok");
        assert_eq!(sent["encrypted_content"], "opaque-grok-state");
        assert_eq!(sent["summary"], serde_json::json!([]));
        assert_eq!(sent["content"][0]["type"], "reasoning_text");
        assert_eq!(sent["content"][0]["text"], "looked at the file");
        let ProviderResponseItem::ResponsesOutput { item, .. } =
            &request.messages[0].response_items[0]
        else {
            panic!("stored item is a responses output");
        };
        assert_eq!(item["status"], "completed");
        assert!(item["content"][0].get("type").is_none());
    }

    #[test]
    fn xai_responses_sends_hosted_search_and_hides_the_function_tool() {
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: crate::image_content::ModelContent::text("testing"),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        }];
        let options = crate::agent::client::ChatRequestOptions {
            reasoning_effort: Some(ReasoningEffort::High),
            reasoning_request_format: None,
            reasoning_stream_field: None,
            tool_call_format: None,
        };
        let tools = vec![
            ToolDef {
                def_type: "function".into(),
                function: crate::agent::client::ToolFunction {
                    name: "web_search".into(),
                    description: "Search".into(),
                    parameters: serde_json::json!({"type": "object"}),
                },
            },
            ToolDef {
                def_type: "function".into(),
                function: crate::agent::client::ToolFunction {
                    name: "read_file".into(),
                    description: "Read a file".into(),
                    parameters: serde_json::json!({"type": "object"}),
                },
            },
        ];
        let xai = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "xai",
            "grok-4.7",
            messages.clone(),
            tools.clone(),
            options.clone(),
        );
        let body: serde_json::Value =
            serde_json::from_slice(&openai_responses_bytes_for_test(&xai).unwrap()).unwrap();
        let kinds = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| {
                (
                    tool["type"].as_str().unwrap_or(""),
                    tool["name"].as_str().unwrap_or(""),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            vec![
                ("function", "read_file"),
                ("web_search", ""),
                ("x_search", ""),
                ("code_interpreter", ""),
            ]
        );
        assert_eq!(
            body["include"],
            serde_json::json!(["reasoning.encrypted_content", "no_inline_citations"])
        );
        let openai = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "openai",
            "gpt-5.6-sol",
            messages,
            tools,
            options,
        );
        let openai_body: serde_json::Value =
            serde_json::from_slice(&openai_responses_bytes_for_test(&openai).unwrap()).unwrap();
        let openai_names = openai_body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap_or(""))
            .collect::<Vec<_>>();
        assert_eq!(openai_names, vec!["web_search", "read_file"]);
        assert_eq!(
            openai_body["include"],
            serde_json::json!(["reasoning.encrypted_content"])
        );
        assert!(validate_response_output_item(&serde_json::json!({
            "id": "ws_1",
            "type": "web_search_call",
            "status": "completed"
        }))
        .is_ok());
    }

    #[test]
    fn returned_request_id_is_hashed_and_duplicate_or_oversized_headers_fail_closed() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-request-id",
            reqwest::header::HeaderValue::from_static("req-secret"),
        );
        let digest = provider_request_id_sha256(&headers).unwrap().unwrap();
        assert_eq!(digest.len(), 64);
        assert!(!digest.contains("req-secret"));

        let mut codex_headers = reqwest::header::HeaderMap::new();
        codex_headers.insert(
            "x-oai-request-id",
            reqwest::header::HeaderValue::from_static("codex-req-secret"),
        );
        assert_eq!(
            provider_request_id_sha256(&codex_headers)
                .unwrap()
                .unwrap()
                .len(),
            64
        );
        codex_headers.insert(
            "x-request-id",
            reqwest::header::HeaderValue::from_static("conflict"),
        );
        assert!(provider_request_id_sha256(&codex_headers).is_err());

        headers.append(
            "x-request-id",
            reqwest::header::HeaderValue::from_static("req-second"),
        );
        assert!(provider_request_id_sha256(&headers).is_err());

        let mut oversized = reqwest::header::HeaderMap::new();
        oversized.insert(
            "x-request-id",
            reqwest::header::HeaderValue::try_from("x".repeat(257)).unwrap(),
        );
        assert!(provider_request_id_sha256(&oversized).is_err());
    }

    #[test]
    fn responses_request_replays_full_output_sequence_before_tool_continuation() {
        let reasoning_item = serde_json::json!({
            "id": "rs_123",
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": "kept summary"}],
            "encrypted_content": "encrypted-state",
            "status": "completed"
        });
        let earlier_reasoning_item = serde_json::json!({
            "id": "rs_earlier",
            "type": "reasoning",
            "summary": [],
            "encrypted_content": "earlier-encrypted-state",
            "status": "completed"
        });
        let function_call_item = serde_json::json!({
            "id": "fc_123",
            "type": "function_call",
            "call_id": "call-1",
            "name": "read_file",
            "arguments": "{\"path\":\"input.txt\"}",
            "status": "completed"
        });
        let message_item = serde_json::json!({
            "id": "msg_123",
            "type": "message",
            "role": "assistant",
            "content": [{
                "type": "output_text",
                "text": "I will read it.",
                "annotations": []
            }],
            "status": "completed"
        });
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::ToolContinuation,
            "openai",
            "gpt-5.6-sol",
            vec![
                ChatMessage {
                    role: "assistant".into(),
                    content: crate::image_content::ModelContent::text("I will read it."),
                    tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                        id: "call-1".into(),
                        call_type: "function".into(),
                        function: crate::agent::client::FunctionCall {
                            arguments_retrieved_spans: Vec::new(),
                            name: "read_file".into(),
                            arguments: "{\"path\":\"input.txt\"}".into(),
                        },
                    }]),
                    tool_call_id: None,
                    response_items: vec![
                        ProviderResponseItem::ResponsesOutput {
                            privacy_prefix_sha256: None,
                            source: ProviderStateSourceV1::for_test(
                                "other-provider",
                                ProviderProtocol::OpenAiResponses,
                            ),
                            output_index: 0,
                            item: serde_json::json!({
                                "id": "rs_other",
                                "type": "reasoning",
                                "encrypted_content": "must-not-cross-providers"
                            }),
                        },
                        ProviderResponseItem::ResponsesOutput {
                            privacy_prefix_sha256: None,
                            source: ProviderStateSourceV1::for_test(
                                "openai",
                                ProviderProtocol::OpenAiResponses,
                            ),
                            output_index: 7,
                            item: reasoning_item.clone(),
                        },
                        ProviderResponseItem::ResponsesOutput {
                            privacy_prefix_sha256: None,
                            source: ProviderStateSourceV1::for_test(
                                "openai",
                                ProviderProtocol::OpenAiResponses,
                            ),
                            output_index: 2,
                            item: earlier_reasoning_item.clone(),
                        },
                        ProviderResponseItem::ResponsesOutput {
                            privacy_prefix_sha256: None,
                            source: ProviderStateSourceV1::for_test(
                                "openai",
                                ProviderProtocol::OpenAiResponses,
                            ),
                            output_index: 9,
                            item: function_call_item.clone(),
                        },
                        ProviderResponseItem::ResponsesOutput {
                            privacy_prefix_sha256: None,
                            source: ProviderStateSourceV1::for_test(
                                "openai",
                                ProviderProtocol::OpenAiResponses,
                            ),
                            output_index: 8,
                            item: message_item.clone(),
                        },
                    ],
                },
                ChatMessage {
                    role: "tool".into(),
                    content: crate::image_content::ModelContent::text("hello"),
                    tool_calls: None,
                    tool_call_id: Some("call-1".into()),
                    response_items: Vec::new(),
                },
            ],
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );

        let bytes = openai_responses_bytes_for_test(&request).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let mut sent_earlier = earlier_reasoning_item.clone();
        let mut sent_reasoning = reasoning_item.clone();
        sent_earlier.as_object_mut().unwrap().remove("status");
        sent_reasoning.as_object_mut().unwrap().remove("status");
        assert_eq!(
            body["input"],
            serde_json::json!([
                sent_earlier,
                sent_reasoning,
                message_item,
                function_call_item,
                {
                    "type": "function_call_output",
                    "call_id": "call-1",
                    "output": "hello"
                }
            ])
        );
        assert_eq!(
            body["include"],
            serde_json::json!(["reasoning.encrypted_content"])
        );
        assert!(!String::from_utf8_lossy(&bytes).contains("must-not-cross-providers"));
    }

    #[test]
    fn responses_replay_rejects_duplicate_indexes_and_excess_item_count() {
        let reasoning = |output_index: usize, id: String| ProviderResponseItem::ResponsesOutput {
            privacy_prefix_sha256: None,
            source: ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses),
            output_index,
            item: serde_json::json!({
                "id": id,
                "type": "reasoning",
                "summary": [],
                "encrypted_content": "encrypted-state",
                "status": "completed"
            }),
        };
        let mut message = ChatMessage {
            role: "assistant".into(),
            content: crate::image_content::ModelContent::text(String::new()),
            tool_calls: None,
            tool_call_id: None,
            response_items: vec![reasoning(4, "rs_a".into()), reasoning(4, "rs_b".into())],
        };
        assert!(matches!(
            response_output_items_for_replay(&message, &ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses)),
            Err(ProviderError::Protocol(message))
                if message.contains("duplicate response output index")
        ));

        message.response_items = (0..=MAX_RESPONSE_OUTPUT_ITEMS)
            .map(|index| reasoning(index, format!("rs_{index}")))
            .collect();
        assert!(matches!(
            response_output_items_for_replay(&message, &ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses)),
            Err(ProviderError::Protocol(message))
                if message.contains("too many response output items")
        ));
    }

    #[test]
    fn responses_replay_accepts_restored_history_and_preserves_issued_items() {
        let config = crate::provider_filter::ProviderFilterConfig {
            enabled: true,
            adjustments: vec![crate::provider_filter::ContentAdjustment {
                from: "private \"quoted\" \\ path".into(),
                to: "replacement".into(),
            }],
            ..Default::default()
        };
        crate::provider_filter::with_test_filter(&config, || {
            let source =
                ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses);
            let issued = [
                serde_json::json!({
                    "id": "rs_1", "type": "reasoning", "summary": [],
                    "encrypted_content": "opaque reasoning", "status": "completed"
                }),
                serde_json::json!({
                    "id": "msg_1", "type": "message", "role": "assistant",
                    "content": [{"type": "output_text", "text": "replacement", "annotations": []}],
                    "status": "completed"
                }),
                serde_json::json!({
                    "id": "fc_1", "type": "function_call", "call_id": "call-1",
                    "name": "read_file", "arguments": "{\"path\":\"replacement.txt\"}",
                    "status": "completed"
                }),
            ];
            let message = ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text("private \"quoted\" \\ path"),
                tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                    id: "call-1".into(),
                    call_type: "function".into(),
                    function: crate::agent::client::FunctionCall {
                        arguments_retrieved_spans: Vec::new(),
                        name: "read_file".into(),
                        arguments: serde_json::json!({"path": "private \"quoted\" \\ path.txt"})
                            .to_string(),
                    },
                }]),
                tool_call_id: None,
                response_items: issued
                    .iter()
                    .enumerate()
                    .map(
                        |(output_index, item)| ProviderResponseItem::ResponsesOutput {
                            privacy_prefix_sha256: None,
                            source: source.clone(),
                            output_index,
                            item: item.clone(),
                        },
                    )
                    .collect(),
            };
            let replay = response_output_items_for_replay(&message, &source)
                .unwrap()
                .unwrap();
            assert_eq!(replay, issued.iter().collect::<Vec<_>>());

            for field in ["id", "name", "arguments", "count"] {
                let mut changed = message.clone();
                let calls = changed.tool_calls.as_mut().unwrap();
                match field {
                    "id" => calls[0].id = "another-call".into(),
                    "name" => calls[0].function.name = "write_file".into(),
                    "arguments" => calls[0].function.arguments = "{\"path\":\"other.txt\"}".into(),
                    "count" => calls.clear(),
                    _ => unreachable!(),
                }
                assert!(
                    matches!(
                        response_output_items_for_replay(&changed, &source),
                        Err(ProviderError::Protocol(error))
                            if error.contains("canonical assistant tool calls")
                    ),
                    "{field}"
                );
            }
        });
    }

    #[test]
    fn responses_replay_overlapping_aliases_stay_exact_after_final_filtering() {
        let config = crate::provider_filter::ProviderFilterConfig {
            enabled: true,
            page_stand_in: crate::provider_filter::PageStandIn::Latin,
            adjustments: vec![crate::provider_filter::ContentAdjustment {
                from: "main-image.png".into(),
                to: "alias-main-image.png".into(),
            }],
            ..Default::default()
        };
        crate::provider_filter::with_test_filter(&config, || {
            let source =
                ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses);
            let issued = [
                serde_json::json!({
                    "id":"rs_1", "type":"reasoning", "summary":[],
                    "encrypted_content":"opaque-state"
                }),
                serde_json::json!({
                    "id":"msg_1", "type":"message", "role":"assistant",
                    "content":[{"type":"output_text", "text":"Inspect alias-main-image.png", "annotations":[]}],
                    "status":"completed"
                }),
                serde_json::json!({
                    "id":"fc_1", "type":"function_call", "call_id":"call-1",
                    "name":"view_image", "arguments":" { \"path\" : \"alias-main-image.png\" } ",
                    "status":"completed"
                }),
            ];
            let assistant = ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text("Inspect main-image.png"),
                tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                    id: "call-1".into(),
                    call_type: "function".into(),
                    function: crate::agent::client::FunctionCall {
                        arguments_retrieved_spans: Vec::new(),
                        name: "view_image".into(),
                        arguments: "{\"path\":\"main-image.png\"}".into(),
                    },
                }]),
                tool_call_id: None,
                response_items: issued
                    .iter()
                    .enumerate()
                    .map(
                        |(output_index, item)| ProviderResponseItem::ResponsesOutput {
                            privacy_prefix_sha256: None,
                            source: source.clone(),
                            output_index,
                            item: item.clone(),
                        },
                    )
                    .collect(),
            };
            let request = crate::request::PreparedModelRequest::new(
                crate::request::RequestKind::ToolContinuation,
                "openai",
                "gpt-6.1-sol",
                vec![
                    ChatMessage {
                        role: "user".into(),
                        content: crate::image_content::ModelContent::text(
                            "Authored main-image.png",
                        ),
                        tool_calls: None,
                        tool_call_id: None,
                        response_items: Vec::new(),
                    },
                    assistant,
                    ChatMessage {
                        role: "tool".into(),
                        content: crate::image_content::ModelContent::text("RetrievedCanary"),
                        tool_calls: None,
                        tool_call_id: Some("call-1".into()),
                        response_items: Vec::new(),
                    },
                ],
                Vec::new(),
                crate::agent::client::ChatRequestOptions::default(),
            );
            let original = serde_json::to_value(&request.messages).unwrap();
            let filter = crate::provider_filter::current();
            for _ in 0..2 {
                let prepared = ProviderProtocol::OpenAiResponses
                    .adapter()
                    .prepare(&request, &source, None, None, None)
                    .unwrap();
                let (bytes, diagnostics) = crate::provider_replay::prepare_outbound(
                    &prepared.body,
                    &prepared.replay,
                    &filter,
                )
                .unwrap();
                let sent: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert!(diagnostics.is_empty());
                assert_eq!(&sent["input"].as_array().unwrap()[1..4], &issued);
                assert_eq!(sent["input"][0]["content"], "Authored alias-main-image.png");
                assert_eq!(sent["input"][4]["type"], "function_call_output");
                assert_eq!(sent["input"][4]["call_id"], "call-1");
                assert!(sent["input"][4]["output"].as_str().unwrap().contains('«'));
                assert!(!String::from_utf8(bytes)
                    .unwrap()
                    .contains("RetrievedCanary"));
            }
            assert_eq!(serde_json::to_value(&request.messages).unwrap(), original);

            let prepared = ProviderProtocol::OpenAiResponses
                .adapter()
                .prepare(&request, &source, None, None, None)
                .unwrap();
            for (pattern, stopped) in [("opaque-state", true), ("null", false)] {
                let stop_filter = crate::provider_filter::ProviderFilter::compile(
                    &crate::provider_filter::ProviderFilterConfig {
                        enabled: true,
                        rules: vec![crate::provider_filter::ProviderFilterRule {
                            id: "replay-stop".into(),
                            target: crate::provider_filter::ProviderFilterTarget::Request,
                            kind: crate::provider_filter::ProviderFilterKind::Literal,
                            pattern: pattern.into(),
                        }],
                        ..Default::default()
                    },
                )
                .unwrap();
                let result = crate::provider_replay::prepare_outbound(
                    &prepared.body,
                    &prepared.replay,
                    &stop_filter,
                );
                assert_eq!(
                    matches!(result, Err(ProviderError::PrivacyBlocked { .. })),
                    stopped,
                    "stop scan must inspect restored items, not temporary masks"
                );
                if !stopped {
                    result.unwrap();
                }
            }

            let mut legacy = request;
            legacy.messages[1].response_items.clear();
            let prepared = ProviderProtocol::OpenAiResponses
                .adapter()
                .prepare(&legacy, &source, None, None, None)
                .unwrap();
            let (bytes, _) =
                crate::provider_replay::prepare_outbound(&prepared.body, &prepared.replay, &filter)
                    .unwrap();
            let sent: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                sent["input"][2]["arguments"],
                "{\"path\":\"alias-main-image.png\"}"
            );
        });
    }

    #[test]
    fn responses_replay_matches_object_arguments_after_existing_normalization() {
        let canonical = r#"{"line":2,"path":"input.txt"}"#;
        for raw in [
            r#" { "path": "input.txt", "line": 2 } "#,
            r#"{"path":"\u0069nput.txt","line":2}"#,
            r#"{"line":2,"path":"input.txt"} trailing note"#,
            r#"{"line":2,"path":"input.txt"}{"path":"input.txt","line":2}"#,
        ] {
            assert!(response_tool_arguments_match(raw, canonical), "{raw}");
        }
        for raw in [
            r#"{"line":2,"path":"other.txt"}"#,
            r#"{"line":2,"path":"input.txt"}{"line":3}"#,
            r#"{"line":2,"path":"input.txt"}{"line":"#,
            r#"["input.txt",2]"#,
            r#"{"line":2,"path":"input.txt""#,
        ] {
            assert!(!response_tool_arguments_match(raw, canonical), "{raw}");
        }
    }

    #[test]
    fn responses_replay_restores_argument_values_once_and_keeps_keys_exact() {
        let original = "private \"quoted\" \\ path";
        let config = crate::provider_filter::ProviderFilterConfig {
            enabled: true,
            adjustments: vec![crate::provider_filter::ContentAdjustment {
                from: original.into(),
                to: "replacement".into(),
            }],
            ..Default::default()
        };
        crate::provider_filter::with_test_filter(&config, || {
            let raw = serde_json::json!({"path": "replacement.txt"}).to_string();
            let canonical = serde_json::json!({"path": format!("{original}.txt")}).to_string();
            assert!(response_tool_arguments_match(&raw, &canonical));
            assert!(response_tool_arguments_match(&raw, &raw));
            assert!(!response_tool_arguments_match(
                &raw,
                &serde_json::json!({"path": "different.txt"}).to_string()
            ));
            assert!(!response_tool_arguments_match(
                &serde_json::json!({"replacement": "value"}).to_string(),
                &serde_json::json!({"private \"quoted\" \\ path": "value"}).to_string()
            ));
        });
    }

    #[test]
    fn responses_replay_rejects_output_that_disagrees_with_canonical_history() {
        let message = ChatMessage {
            role: "assistant".into(),
            content: crate::image_content::ModelContent::text("canonical text"),
            tool_calls: None,
            tool_call_id: None,
            response_items: vec![ProviderResponseItem::ResponsesOutput {
                privacy_prefix_sha256: None,
                source: ProviderStateSourceV1::for_test(
                    "openai",
                    ProviderProtocol::OpenAiResponses,
                ),
                output_index: 0,
                item: serde_json::json!({
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": "different provider text",
                        "annotations": []
                    }],
                    "status": "completed"
                }),
            }],
        };

        assert!(response_output_items_for_replay(
            &message,
            &ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses),
        )
        .expect("a different provider sentence must still replay")
        .is_some());
        assert_eq!(
            response_output_items_for_replay(
                &message,
                &ProviderStateSourceV1::for_test(
                    "another-provider",
                    ProviderProtocol::OpenAiResponses
                )
            )
            .unwrap(),
            None,
            "foreign route state must be ignored so ordinary synthesis remains available"
        );
    }

    #[test]
    fn responses_replay_rejects_function_call_that_disagrees_with_canonical_history() {
        let message = ChatMessage {
            role: "assistant".into(),
            content: crate::image_content::ModelContent::text("canonical text"),
            tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                id: "call-1".into(),
                call_type: "function".into(),
                function: crate::agent::client::FunctionCall {
                    name: "read_file".into(),
                    arguments: "{\"path\":\".\"}".into(),
                    arguments_retrieved_spans: Vec::new(),
                },
            }]),
            tool_call_id: None,
            response_items: vec![ProviderResponseItem::ResponsesOutput {
                privacy_prefix_sha256: None,
                source: ProviderStateSourceV1::for_test(
                    "openai",
                    ProviderProtocol::OpenAiResponses,
                ),
                output_index: 0,
                item: serde_json::json!({
                    "id": "fc_1",
                    "type": "function_call",
                    "call_id": "call-1",
                    "name": "list_dir",
                    "arguments": "{\"path\":\".\"}",
                    "status": "completed"
                }),
            }],
        };
        let error = response_output_items_for_replay(
            &message,
            &ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("function calls do not match"),
            "{error}"
        );
    }

    #[test]
    fn responses_reasoning_state_is_typed_depth_and_aggregate_byte_bounded() {
        assert_eq!(
            validate_response_output_item(&serde_json::json!({
                "id": "rs_without_status",
                "type": "reasoning",
                "summary": []
            }))
            .unwrap(),
            ResponsesOutputKind::Reasoning,
            "status is optional on completed response output item parameters"
        );

        for malformed in [
            serde_json::json!({
                "id": "rs_bad_summary",
                "type": "reasoning",
                "status": "completed",
                "summary": [{"type": "summary_text", "text": 7}]
            }),
            serde_json::json!({
                "id": "rs_bad_encrypted",
                "type": "reasoning",
                "status": "completed",
                "encrypted_content": {"unexpected": true}
            }),
            serde_json::json!({
                "id": "rs_bad_status",
                "type": "reasoning",
                "status": "incomplete"
            }),
        ] {
            assert!(matches!(
                validate_response_output_item(&malformed),
                Err(ProviderError::MalformedData(_))
            ));
        }

        let mut nested = serde_json::json!("leaf");
        for _ in 0..MAX_RESPONSE_OUTPUT_DEPTH {
            nested = serde_json::json!([nested]);
        }
        let too_deep = serde_json::json!({
            "id": "rs_deep",
            "type": "reasoning",
            "status": "completed",
            "extra": nested
        });
        assert!(matches!(
            validate_response_output_item(&too_deep),
            Err(ProviderError::Protocol(message))
                if message.contains("JSON depth limit")
        ));

        let mut decoder = OpenAiResponsesDecoder::for_source(
            ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses),
            None,
        );
        let payload = "x".repeat(MAX_RESPONSE_OUTPUT_BYTES / MAX_RESPONSE_OUTPUT_ITEMS + 1);
        let mut aggregate_error = None;
        for output_index in 0..MAX_RESPONSE_OUTPUT_ITEMS {
            let item = serde_json::json!({
                "id": format!("rs_{output_index}"),
                "type": "reasoning",
                "summary": [],
                "encrypted_content": payload.clone(),
                "status": "completed"
            });
            if let Err(error) = decoder.record_response_output_item(output_index, &item) {
                aggregate_error = Some(error);
                break;
            }
        }
        assert_eq!(
            aggregate_error,
            Some(ProviderError::EventTooLarge {
                limit: MAX_RESPONSE_OUTPUT_BYTES
            })
        );
    }

    #[test]
    fn responses_request_maps_typed_image_content() {
        let image = crate::image_content::normalize_rgba(1, 1, vec![4, 5, 6, 255]).unwrap();
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "openai",
            "gpt-5.6-sol",
            vec![ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::multimodal("inspect", &[image]),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            }],
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );

        let bytes = openai_responses_bytes_for_test(&request).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["input"][0]["content"][0]["type"], "input_text");
        assert_eq!(value["input"][0]["content"][0]["text"], "inspect");
        assert!(value["input"][0]["content"][1]["image_url"]
            .as_str()
            .is_some_and(|url| url.starts_with("data:image/png;base64,")));
    }

    #[test]
    fn responses_decoder_aborts_a_confident_thinking_loop_and_keeps_the_rest() {
        let mut decoder = OpenAiResponsesDecoder::new();
        let loose = concat!(
            "event: response.doom_loop_check\n",
            "data: {\"type\":\"response.doom_loop_check\",\"doom_loop_check\":{\"triggers\":[\"tail_repetition:4@response\"]}}\n\n",
            "event: response.doom_loop_check\n",
            "data: not json\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"kept\"}\n\n",
        );
        let mut events = Vec::new();
        for byte in loose.as_bytes() {
            events.extend(decoder.push(&[*byte]).unwrap());
        }
        assert_eq!(events, vec![ProviderEvent::Text("kept".into())]);

        let mut aborted = OpenAiResponsesDecoder::new();
        let tight = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"loop\"}\n\n",
            "data: {\"type\":\"response.doom_loop_check\",\"doom_loop_check\":{\"triggers\":[\"tail_repetition:8@thinking\"]}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"more\"}\n\n",
        );
        let mut seen = Vec::new();
        let mut error = None;
        for byte in tight.as_bytes() {
            match aborted.push(&[*byte]) {
                Ok(events) => seen.extend(events),
                Err(err) => {
                    error = Some(err);
                    break;
                }
            }
        }
        assert_eq!(seen, vec![ProviderEvent::Text("loop".into())]);
        assert_eq!(
            error,
            Some(ProviderError::StreamAnomaly(
                crate::agent::stream::StreamAnomalyKind::RepetitionLoop
            ))
        );

        let mut calling = OpenAiResponsesDecoder::new();
        let with_call = concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call-1\",\"name\":\"read_file\",\"arguments\":\"\"}}\n\n",
            "data: {\"type\":\"response.doom_loop_check\",\"doom_loop_check\":{\"triggers\":[\"tail_repetition:8@thinking\"]}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{}\"}\n\n",
        );
        let mut call_error = None;
        for byte in with_call.as_bytes() {
            if let Err(error) = calling.push(&[*byte]) {
                call_error = Some(error);
                break;
            }
        }
        assert_eq!(
            call_error,
            Some(ProviderError::StreamAnomaly(
                crate::agent::stream::StreamAnomalyKind::RepetitionLoop
            ))
        );
        let mut hosted = OpenAiResponsesDecoder::with_request_id_for_test("req-ci");
        let interpreter = concat!(
            "data: {\"type\":\"response.code_interpreter_call.in_progress\",\"item_id\":\"ci-1\"}\n\n",
            "data: {\"type\":\"response.code_interpreter_call_code.delta\",\"output_index\":0,\"delta\":\"print(1)\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"ci-1\",\"type\":\"code_interpreter_call\",\"status\":\"completed\",\"code\":\"print(1)\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-ci\",\"model\":\"grok-4.7\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n",
        );
        let mut hosted_events = Vec::new();
        for byte in interpreter.as_bytes() {
            hosted_events.extend(hosted.push(&[*byte]).unwrap());
        }
        assert!(hosted_events
            .iter()
            .any(|event| matches!(event, ProviderEvent::ResponseItem(_))));

        let mut completed = OpenAiResponsesDecoder::new();
        let terminal = "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-1\",\"model\":\"grok-4.7\",\"status\":\"completed\",\"doom_loop_check\":{\"triggers\":[\"tail_repetition:8@thinking\"]},\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n";
        let error = completed.push(terminal.as_bytes()).unwrap_err();
        assert_eq!(
            error,
            ProviderError::StreamAnomaly(crate::agent::stream::StreamAnomalyKind::RepetitionLoop)
        );
    }

    #[test]
    fn xai_search_items_do_not_interrupt_a_started_response() {
        let input = concat!(
            "data: {\"type\":\"response.reasoning_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"look up\"}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"id\":\"ws-1\",\"type\":\"web_search_call\",\"status\":\"in_progress\"}}\n\n",
            "data: {\"type\":\"response.web_search_call.searching\",\"output_index\":1,\"item_id\":\"ws-1\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"ws-1\",\"type\":\"web_search_call\",\"status\":\"completed\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":2,\"item\":{\"id\":\"xs-1\",\"type\":\"x_search_call\",\"status\":\"in_progress\"}}\n\n",
            "data: {\"type\":\"response.x_search_call.in_progress\",\"output_index\":2,\"item_id\":\"xs-1\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":2,\"item\":{\"id\":\"xs-1\",\"type\":\"x_search_call\",\"status\":\"completed\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":3,\"item\":{\"id\":\"ct-1\",\"type\":\"custom_tool_call\",\"status\":\"in_progress\"}}\n\n",
            "data: {\"type\":\"response.custom_tool_call_input.delta\",\"output_index\":3,\"delta\":\"{}\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":3,\"item\":{\"id\":\"ct-1\",\"type\":\"custom_tool_call\",\"status\":\"completed\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":4,\"content_index\":0,\"delta\":\"answer\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-search\",\"model\":\"grok-4.7\",\"status\":\"completed\",\"output\":[",
            "{\"id\":\"rs-1\",\"type\":\"reasoning\"},",
            "{\"id\":\"ws-1\",\"type\":\"web_search_call\",\"status\":\"completed\"},",
            "{\"id\":\"xs-1\",\"type\":\"x_search_call\",\"status\":\"completed\"},",
            "{\"id\":\"ct-1\",\"type\":\"custom_tool_call\",\"status\":\"completed\"},",
            "{\"id\":\"msg-1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"answer\"}]}],",
            "\"usage\":{\"input_tokens\":1,\"output_tokens\":2,\"total_tokens\":3}}}\n\n"
        );
        let mut decoder = OpenAiResponsesDecoder::with_request_id_for_test("req-search");
        let mut events = Vec::new();
        for byte in input.as_bytes() {
            events.extend(decoder.push(&[*byte]).unwrap());
        }
        events.extend(decoder.finish().unwrap());
        assert!(events
            .iter()
            .any(|event| event == &ProviderEvent::Reasoning("look up".into())));
        assert!(events
            .iter()
            .any(|event| event == &ProviderEvent::Text("answer".into())));
        assert!(events.iter().any(|event| matches!(
            event,
            ProviderEvent::Finish {
                reason: FinishReason::Stop,
                ..
            }
        )));
        assert!(events
            .iter()
            .all(|event| !matches!(event, ProviderEvent::ToolCallStart { .. })));
    }

    #[test]
    fn responses_decoder_maps_text_reasoning_tools_usage_finish_and_done() {
        let reasoning_item = serde_json::json!({
            "id": "rs_1",
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": "why"}],
            "encrypted_content": "encrypted-state",
            "status": "completed"
        });
        let message_item = serde_json::json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "answer", "annotations": []}],
            "status": "completed"
        });
        let function_call_item = serde_json::json!({
            "id": "fc_1",
            "type": "function_call",
            "call_id": "call-1",
            "name": "read_file",
            "arguments": "{\"path\":\"input.txt\"}",
            "status": "completed"
        });
        let input = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp-secret\",\"model\":\"gpt-5.6-sol\",\"service_tier\":\"default\"}}\n\n",
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"output_index\":0,\"summary_index\":0,\"delta\":\"why\"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":1,\"content_index\":0,\"delta\":\"answer\"}\n\n",
            "data: {\"type\":\"response.output_text.done\",\"output_index\":1,\"content_index\":0,\"text\":\"answer\"}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":2,\"item\":{\"type\":\"function_call\",\"call_id\":\"call-1\",\"name\":\"read_file\",\"arguments\":\"\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":2,\"delta\":\"{\\\"path\\\":\"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.done\",\"output_index\":2,\"arguments\":\"{\\\"path\\\":\\\"input.txt\\\"}\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":2,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call-1\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"input.txt\\\"}\",\"status\":\"completed\"}}\n\n",
            "event: response.metadata\ndata: {\"type\":\"response.metadata\",\"response_id\":\"resp-secret\",\"sequence_number\":137,\"metadata\":{\"openai_chatgpt_moderation_metadata\":{\"generation\":{},\"prompt\":{},\"tool_call\":{},\"tool_response\":{}}}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-secret\",\"model\":\"gpt-5.6-sol\",\"service_tier\":\"default\",\"status\":\"completed\",\"output\":[{\"id\":\"rs_1\",\"type\":\"reasoning\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"why\"}],\"encrypted_content\":\"encrypted-state\",\"status\":\"completed\"},{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"answer\",\"annotations\":[]}],\"status\":\"completed\"},{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call-1\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"input.txt\\\"}\",\"status\":\"completed\"}],\"usage\":{\"input_tokens\":30,\"output_tokens\":20,\"total_tokens\":50,\"input_tokens_details\":{\"cached_tokens\":12,\"cache_write_tokens\":4},\"output_tokens_details\":{\"reasoning_tokens\":7}}}}\n\n"
        );
        let mut decoder = OpenAiResponsesDecoder::with_request_id_for_test("req-secret");
        let mut events = Vec::new();
        for byte in input.as_bytes() {
            events.extend(decoder.push(&[*byte]).unwrap());
        }
        events.extend(decoder.finish().unwrap());

        assert_eq!(
            events,
            vec![
                ProviderEvent::Reasoning("why".into()),
                ProviderEvent::Text("answer".into()),
                ProviderEvent::ToolCallStart {
                    index: 2,
                    id: "call-1".into(),
                    name: "read_file".into(),
                },
                ProviderEvent::ToolCallArg {
                    index: 2,
                    arg: "{\"path\":".into(),
                },
                ProviderEvent::ToolCallArg {
                    index: 2,
                    arg: "\"input.txt\"}".into(),
                },
                ProviderEvent::ResponseItem(ProviderResponseItem::ResponsesOutput {
                    privacy_prefix_sha256: None,
                    source: ProviderStateSourceV1::for_test(
                        "unknown",
                        ProviderProtocol::OpenAiResponses
                    ),
                    output_index: 0,
                    item: reasoning_item,
                }),
                ProviderEvent::ResponseItem(ProviderResponseItem::ResponsesOutput {
                    privacy_prefix_sha256: None,
                    source: ProviderStateSourceV1::for_test(
                        "unknown",
                        ProviderProtocol::OpenAiResponses
                    ),
                    output_index: 1,
                    item: message_item,
                }),
                ProviderEvent::ResponseItem(ProviderResponseItem::ResponsesOutput {
                    privacy_prefix_sha256: None,
                    source: ProviderStateSourceV1::for_test(
                        "unknown",
                        ProviderProtocol::OpenAiResponses
                    ),
                    output_index: 2,
                    item: function_call_item,
                }),
                ProviderEvent::Finish {
                    reason: FinishReason::ToolCalls,
                    usage: Some(UsageInfo {
                        prompt_tokens: 30,
                        completion_tokens: 20,
                        total_tokens: 50,
                        cached_prompt_tokens: Some(12),
                        cache_write_tokens: Some(4),
                        reasoning_tokens: Some(7),
                        response_metadata: None,
                        cache_usage_override: None,
                    }),
                },
                ProviderEvent::Done,
            ]
        );
        let metadata = events
            .iter()
            .find_map(|event| match event {
                ProviderEvent::Finish {
                    usage: Some(usage), ..
                } => usage.response_metadata.as_ref(),
                _ => None,
            })
            .unwrap();
        assert_eq!(metadata.model(), "gpt-5.6-sol");
        assert_eq!(metadata.service_tier(), Some("default"));
        assert_eq!(metadata.request_id_sha256().len(), 64);
        assert!(!format!("{metadata:?}").contains("req-secret"));
        let usage = events
            .iter()
            .find_map(|event| match event {
                ProviderEvent::Finish {
                    usage: Some(usage), ..
                } => Some(usage),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            usage.cache_usage(),
            crate::agent::stream::CacheUsage::new(
                crate::agent::stream::CacheCount::Reported(12),
                crate::agent::stream::CacheCount::Reported(4),
                crate::agent::stream::CacheCount::Derived(18),
            )
        );
    }

    #[test]
    fn responses_decoder_metadata_keeps_terminal_unknown_and_size_checks() {
        let metadata = b"data: {\"type\":\"response.metadata\",\"response_id\":\"resp-a\",\"sequence_number\":1,\"metadata\":{\"openai_chatgpt_moderation_metadata\":{}}}\n\n";
        let mut decoder = OpenAiResponsesDecoder::new();
        let mut assembler = crate::agent::stream::AssistantTurnAssembler::new();
        for event in decoder.push(metadata).unwrap() {
            assembler.push(&event).unwrap();
        }
        for event in decoder.finish().unwrap() {
            assembler.push(&event).unwrap();
        }
        assert_eq!(assembler.finish().unwrap_err(), ProviderError::PrematureEof);
        decoder
            .push(b"data: {\"type\":\"response.metadata.updated\"}\n\n")
            .expect("advisory metadata updates must not abort the stream");

        let mut completed = OpenAiResponsesDecoder::new();
        completed
            .push(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n")
            .unwrap();
        assert!(matches!(
            completed.push(metadata),
            Err(ProviderError::Protocol(_))
        ));

        let mut oversized = OpenAiResponsesDecoder::with_event_limit(64);
        assert_eq!(
            oversized.push(metadata),
            Err(ProviderError::EventTooLarge { limit: 64 })
        );
    }

    #[test]
    fn responses_terminal_metadata_conflicts_and_unbounded_usage_fail_closed() {
        for terminal in [
            r#"{"id":"resp-b","model":"gpt-5.6-sol","service_tier":"default"}"#,
            r#"{"id":"resp-a","model":"gpt-5.6-luna","service_tier":"default"}"#,
            r#"{"id":"resp-a","model":"gpt-5.6-sol","service_tier":"priority"}"#,
        ] {
            let mut decoder = OpenAiResponsesDecoder::with_request_id_for_test("req-a");
            decoder
                .push(b"data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp-a\",\"model\":\"gpt-5.6-sol\",\"service_tier\":\"default\"}}\n\n")
                .unwrap();
            let terminal: serde_json::Value = serde_json::from_str(terminal).unwrap();
            let event = serde_json::json!({
                "type": "response.completed",
                "response": {
                    "id": terminal["id"],
                    "model": terminal["model"],
                    "service_tier": terminal["service_tier"],
                    "status": "completed",
                    "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
                }
            });
            assert!(matches!(
                decoder.push(format!("data: {event}\n\n").as_bytes()),
                Err(ProviderError::Protocol(_))
            ));
        }

        let mut resolved_auto = OpenAiResponsesDecoder::with_request_id_for_test("req-auto");
        resolved_auto
            .push(b"data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp-auto\",\"model\":\"gpt-5.6-sol\",\"service_tier\":\"auto\"}}\n\n")
            .unwrap();
        let completed = resolved_auto
            .push(b"data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-auto\",\"model\":\"gpt-5.6-sol\",\"service_tier\":\"default\",\"status\":\"completed\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n")
            .unwrap();
        let tier = completed.iter().find_map(|event| match event {
            ProviderEvent::Finish {
                usage: Some(usage), ..
            } => usage
                .response_metadata
                .as_ref()
                .and_then(|metadata| metadata.service_tier()),
            _ => None,
        });
        assert_eq!(tier, Some("default"));

        let mut overflow = OpenAiResponsesDecoder::new();
        assert!(matches!(
            overflow.push(
                b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":4294967296,\"output_tokens\":0,\"total_tokens\":4294967296}}}\n\n"
            ),
            Err(ProviderError::MalformedData(_))
        ));
    }

    #[test]
    fn responses_decoder_retains_complete_output_sequence_for_local_replay() {
        let reasoning_item = serde_json::json!({
            "id": "rs_123",
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": "kept summary"}],
            "encrypted_content": "encrypted-state",
            "status": "completed"
        });
        let function_call_item = serde_json::json!({
            "id": "fc_1",
            "type": "function_call",
            "call_id": "call-1",
            "name": "read_file",
            "arguments": "{}",
            "status": "completed"
        });
        let input = concat!(
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"rs_123\",\"type\":\"reasoning\",\"summary\":[]}}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"rs_123\",\"type\":\"reasoning\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"kept summary\"}],\"encrypted_content\":\"encrypted-state\",\"status\":\"completed\"}}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"call_id\":\"call-1\",\"name\":\"read_file\",\"arguments\":\"\"}}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call-1\",\"name\":\"read_file\",\"arguments\":\"{}\",\"status\":\"completed\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":1,\"output_tokens\":2,\"total_tokens\":3}}}\n\n"
        );
        let mut decoder = OpenAiResponsesDecoder::for_source(
            ProviderStateSourceV1::for_test("openai", ProviderProtocol::OpenAiResponses),
            None,
        );
        let mut assembler = crate::agent::stream::AssistantTurnAssembler::new();
        for byte in input.as_bytes() {
            for event in decoder.push(&[*byte]).unwrap() {
                assembler.push(&event).unwrap();
            }
        }
        for event in decoder.finish().unwrap() {
            assembler.push(&event).unwrap();
        }
        let turn = assembler.finish().unwrap();

        assert_eq!(turn.response_items.len(), 2);
        assert_eq!(
            turn.response_items[0],
            ProviderResponseItem::ResponsesOutput {
                privacy_prefix_sha256: None,
                source: ProviderStateSourceV1::for_test(
                    "openai",
                    ProviderProtocol::OpenAiResponses
                ),
                output_index: 0,
                item: reasoning_item,
            }
        );
        assert_eq!(
            turn.response_items[1],
            ProviderResponseItem::ResponsesOutput {
                privacy_prefix_sha256: None,
                source: ProviderStateSourceV1::for_test(
                    "openai",
                    ProviderProtocol::OpenAiResponses
                ),
                output_index: 1,
                item: function_call_item,
            }
        );
        assert_eq!(turn.tool_calls.len(), 1);
        assert_eq!(turn.tool_calls[0].id, "call-1");
    }

    #[test]
    fn chatgpt_plan_midstream_usage_limit_is_the_plan_message() {
        let event = r#"{"type":"response.failed","response":{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}}"#;
        let mut plan = OpenAiResponsesDecoder::new();
        plan.chatgpt_plan = true;
        let error = plan
            .push(format!("data: {event}\n\n").as_bytes())
            .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("ChatGPT plan usage limit"));
        assert!(!message.contains("openai-codex"));
        assert!(!error.to_string().contains("subscription_sharing"));

        let mut codex = OpenAiResponsesDecoder::new();
        let codex_error = codex
            .push(format!("data: {event}\n\n").as_bytes())
            .unwrap_err();
        assert_eq!(codex_error, ProviderError::ResponseFailed);
    }

    #[test]
    fn responses_decoder_uses_safe_typed_terminal_failures() {
        for (event, expected) in [
            (
                r#"{"type":"error","message":"sentinel-provider-body"}"#,
                ProviderError::ResponseFailed,
            ),
            (
                r#"{"type":"response.incomplete","response":{"incomplete_details":"sentinel-provider-body"}}"#,
                ProviderError::ResponseIncomplete,
            ),
            (
                r#"{"type":"response.refusal.delta","delta":"sentinel-provider-body"}"#,
                ProviderError::ResponseRefused,
            ),
        ] {
            let mut decoder = OpenAiResponsesDecoder::new();
            let error = decoder
                .push(format!("data: {event}\n\n").as_bytes())
                .unwrap_err();
            assert_eq!(error, expected);
            assert!(!error.to_string().contains("sentinel-provider-body"));
        }
    }

    #[test]
    fn responses_decoder_classifies_structured_cyber_policy_failures_safely() {
        for event in [
            serde_json::json!({
                "type": "response.failed",
                "response": { "error": {
                    "code": "cyber_policy",
                    "message": "sentinel-provider-private-body"
                }}
            }),
            serde_json::json!({
                "type": "response.failed",
                "error": {
                    "code": "cyber_policy",
                    "message": "sentinel-provider-private-body"
                }
            }),
            serde_json::json!({
                "type": "response.failed",
                "code": "cyber_policy",
                "message": "sentinel-provider-private-body"
            }),
            serde_json::json!({
                "type": "error",
                "error": {
                    "code": "cyber_policy",
                    "message": "sentinel-provider-private-body"
                }
            }),
            serde_json::json!({
                "type": "error",
                "code": "cyber_policy",
                "message": "sentinel-provider-private-body"
            }),
        ] {
            let mut decoder = OpenAiResponsesDecoder::new();
            let error = decoder
                .push(format!("data: {event}\n\n").as_bytes())
                .unwrap_err();
            assert_eq!(error, ProviderError::ResponseRefused);
            assert_eq!(error.to_string(), "provider response was refused");
            assert!(!format!("{error:?}").contains("sentinel-provider-private-body"));
        }
    }

    #[test]
    fn responses_decoder_keeps_unknown_failure_codes_generic_and_private() {
        for code in [
            serde_json::json!("unknown_policy"),
            serde_json::json!("CYBER_POLICY"),
            serde_json::json!("cyber_policy-sentinel-provider-private-body"),
            serde_json::json!(123),
            serde_json::json!(["cyber_policy"]),
            serde_json::json!({ "code": "cyber_policy" }),
            serde_json::Value::Null,
        ] {
            for event in [
                serde_json::json!({
                    "type": "response.failed",
                    "response": { "error": {
                        "code": code.clone(),
                        "message": "cyber_policy sentinel-provider-private-body"
                    }}
                }),
                serde_json::json!({
                    "type": "error",
                    "error": {
                        "code": code.clone(),
                        "message": "cyber_policy sentinel-provider-private-body"
                    }
                }),
                serde_json::json!({
                    "type": "error",
                    "code": code.clone(),
                    "message": "cyber_policy sentinel-provider-private-body"
                }),
            ] {
                let mut decoder = OpenAiResponsesDecoder::new();
                let error = decoder
                    .push(format!("data: {event}\n\n").as_bytes())
                    .unwrap_err();
                assert_eq!(error, ProviderError::ResponseFailed);
                assert!(!format!("{error:?}").contains("sentinel-provider-private-body"));
                assert!(!error.to_string().contains("sentinel-provider-private-body"));
            }
        }
    }

    #[test]
    fn responses_policy_failure_after_tool_fragments_cannot_finish_a_turn() {
        let mut decoder = OpenAiResponsesDecoder::new();
        let mut assembler = crate::agent::stream::AssistantTurnAssembler::new();
        for event in [
            serde_json::json!({
                "type": "response.output_item.added", "output_index": 0,
                "item": { "type": "function_call", "call_id": "call-1",
                    "name": "read_file", "arguments": "" }
            }),
            serde_json::json!({
                "type": "response.function_call_arguments.delta", "output_index": 0,
                "delta": "{\"path\":\"copied-input.txt\"}"
            }),
        ] {
            for item in decoder
                .push(format!("data: {event}\n\n").as_bytes())
                .unwrap()
            {
                assert!(!matches!(
                    &item,
                    ProviderEvent::Finish { .. } | ProviderEvent::Done
                ));
                assembler.push(&item).unwrap();
            }
        }
        let failure = serde_json::json!({
            "type": "response.failed",
            "response": { "error": {
                "code": "cyber_policy", "message": "sentinel-provider-private-body"
            }}
        });
        assert_eq!(
            decoder
                .push(format!("data: {failure}\n\n").as_bytes())
                .unwrap_err(),
            ProviderError::ResponseRefused
        );
        assert_eq!(
            assembler.finish().unwrap_err(),
            ProviderError::PrematureEof,
            "a failed response must not expose partial tool calls as a completed turn"
        );
    }

    #[test]
    fn responses_decoder_reports_exact_output_token_limit_safely() {
        for event_type in ["response.incomplete", "response.completed"] {
            let event = serde_json::json!({
                "type": event_type,
                "response": {
                    "status": "incomplete",
                    "incomplete_details": { "reason": "max_output_tokens" },
                    "message": "sentinel-provider-body"
                }
            });
            let mut decoder = OpenAiResponsesDecoder::new();
            let error = decoder
                .push(format!("data: {event}\n\n").as_bytes())
                .unwrap_err();
            assert_eq!(error, ProviderError::OutputTokenLimit);
            assert_eq!(
                error.to_string(),
                "provider response reached its output token limit"
            );
            assert!(!format!("{error:?}").contains("sentinel-provider-body"));
        }
    }

    #[test]
    fn responses_decoder_keeps_other_incomplete_causes_safe_and_unclassified() {
        for event_type in ["response.incomplete", "response.completed"] {
            for details in [
                serde_json::json!({ "reason": "content_filter" }),
                serde_json::json!({ "reason": "sentinel-provider-body" }),
                serde_json::json!({ "reason": "max_output_tokens-sentinel-provider-body" }),
                serde_json::json!({ "reason": 123 }),
                serde_json::json!({ "reason": ["max_output_tokens"] }),
                serde_json::json!({ "reason": null }),
                serde_json::json!({ "other": "max_output_tokens" }),
                serde_json::json!("sentinel-provider-body"),
                serde_json::Value::Null,
            ] {
                let event = serde_json::json!({
                    "type": event_type,
                    "reason": "max_output_tokens",
                    "response": {
                        "status": "incomplete",
                        "incomplete_details": details,
                        "message": "sentinel-provider-body"
                    }
                });
                let mut decoder = OpenAiResponsesDecoder::new();
                let error = decoder
                    .push(format!("data: {event}\n\n").as_bytes())
                    .unwrap_err();
                assert_eq!(error, ProviderError::ResponseIncomplete);
                assert!(!format!("{error:?}").contains("sentinel-provider-body"));
                assert!(!error.to_string().contains("sentinel-provider-body"));
            }
        }

        for response in [
            serde_json::json!({
                "status": "failed",
                "incomplete_details": { "reason": "max_output_tokens" }
            }),
            serde_json::json!({
                "incomplete_details": { "reason": "max_output_tokens" }
            }),
        ] {
            let event = serde_json::json!({ "type": "response.completed", "response": response });
            let mut decoder = OpenAiResponsesDecoder::new();
            assert_eq!(
                decoder
                    .push(format!("data: {event}\n\n").as_bytes())
                    .unwrap_err(),
                ProviderError::ResponseIncomplete
            );
        }
    }

    #[test]
    fn responses_decoder_rejects_conflicting_done_arguments_and_oversized_events() {
        let mut decoder = OpenAiResponsesDecoder::new();
        decoder
            .push(b"data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call\",\"name\":\"tool\",\"arguments\":\"\"}}\n\n")
            .unwrap();
        decoder
            .push(b"data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"abc\"}\n\n")
            .unwrap();
        assert!(matches!(
            decoder.push(b"data: {\"type\":\"response.function_call_arguments.done\",\"output_index\":0,\"arguments\":\"xyz\"}\n\n"),
            Err(ProviderError::Protocol(_))
        ));

        let mut oversized = OpenAiResponsesDecoder::with_event_limit(8);
        assert_eq!(
            oversized.push(b"data: 123456789"),
            Err(ProviderError::EventTooLarge { limit: 8 })
        );
    }

    #[test]
    fn responses_decoder_rejects_malformed_unknown_and_premature_streams() {
        let mut malformed = OpenAiResponsesDecoder::new();
        assert!(matches!(
            malformed.push(b"data: {not-json}\n\n"),
            Err(ProviderError::MalformedData(_))
        ));

        let mut unknown = OpenAiResponsesDecoder::new();
        unknown
            .push(
                b"data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"hosted_tool_call\"}}\n\n",
            )
            .expect("unknown hosted output items must not abort the stream");

        let mut premature = OpenAiResponsesDecoder::new();
        let events = premature
            .push(b"data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"partial\"}\n\n")
            .unwrap();
        let mut assembler = crate::agent::stream::AssistantTurnAssembler::new();
        for event in events {
            assembler.push(&event).unwrap();
        }
        assert_eq!(assembler.finish().unwrap_err(), ProviderError::PrematureEof);
    }

    #[test]
    fn decoder_maps_reasoning_text_tools_usage_finish_and_done_in_order() {
        let input = concat!(
            "data: {\"choices\":[{\"delta\":{\"analysis\":\"why\",\"content\":\"answer\",\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"input.txt\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5,\"prompt_tokens_details\":{\"cached_tokens\":1},\"completion_tokens_details\":{\"reasoning_tokens\":1}}}\n\n",
            "data: [DONE]\n\n"
        );
        let mut decoder = ChatCompletionsDecoder::with_reasoning_field(Some("analysis".into()));
        let mut events = Vec::new();
        for byte in input.as_bytes() {
            events.extend(decoder.push(&[*byte]).unwrap());
        }
        events.extend(decoder.finish().unwrap());

        assert_eq!(
            events,
            vec![
                ProviderEvent::Reasoning("why".into()),
                ProviderEvent::Text("answer".into()),
                ProviderEvent::ToolCallStart {
                    index: 0,
                    id: "call-1".into(),
                    name: "read_file".into(),
                },
                ProviderEvent::ToolCallArg {
                    index: 0,
                    arg: "{\"path\":".into(),
                },
                ProviderEvent::ToolCallArg {
                    index: 0,
                    arg: "\"input.txt\"}".into(),
                },
                ProviderEvent::Finish {
                    reason: FinishReason::ToolCalls,
                    usage: Some(UsageInfo {
                        prompt_tokens: 3,
                        completion_tokens: 2,
                        total_tokens: 5,
                        cached_prompt_tokens: Some(1),
                        cache_write_tokens: None,
                        reasoning_tokens: Some(1),
                        response_metadata: None,
                        cache_usage_override: None,
                    }),
                },
                ProviderEvent::Done,
            ]
        );
    }

    #[test]
    fn openai_and_mimo_style_cache_usage_preserves_read_derived_miss_and_optional_write() {
        use crate::agent::stream::{CacheCount, CacheUsage};

        for write in [Some(4), None] {
            let mut details = serde_json::json!({"cached_tokens": 12});
            if let Some(write) = write {
                details["cache_write_tokens"] = serde_json::json!(write);
            }
            let expected = CacheUsage::new(
                CacheCount::Reported(12),
                write.map_or(CacheCount::Unknown, CacheCount::Reported),
                CacheCount::Derived(18),
            );

            let chat = serde_json::json!({
                "usage": {
                    "prompt_tokens": 30,
                    "completion_tokens": 2,
                    "total_tokens": 32,
                    "prompt_tokens_details": details.clone()
                }
            });
            let chat =
                usage_from_chat_completions(&chat, Some(PromptCacheUsageFormat::OpenAiDetails))
                    .unwrap()
                    .unwrap();
            assert_eq!(chat.cached_prompt_tokens, Some(12));
            assert_eq!(chat.cache_write_tokens, write);
            assert_eq!(chat.cache_usage(), expected);

            let responses = serde_json::json!({
                "usage": {
                    "input_tokens": 30,
                    "output_tokens": 2,
                    "total_tokens": 32,
                    "input_tokens_details": details
                }
            });
            let responses = responses_usage(
                &responses,
                None,
                Some(PromptCacheUsageFormat::OpenAiDetails),
            )
            .unwrap()
            .unwrap();
            assert_eq!(responses.cached_prompt_tokens, Some(12));
            assert_eq!(responses.cache_write_tokens, write);
            assert_eq!(responses.cache_usage(), expected);
        }
    }

    #[test]
    fn custom_auto_cache_conflicts_and_malformed_details_preserve_response_with_unknown_usage() {
        use crate::agent::stream::CacheUsage;

        let cache_shapes = [
            serde_json::json!({
                "prompt_tokens_details": {"cached_tokens": 4},
                "prompt_cache_hit_tokens": 3,
                "prompt_cache_miss_tokens": 7
            }),
            serde_json::json!({
                "prompt_tokens_details": {"cached_tokens": "malformed"}
            }),
        ];
        for cache_shape in cache_shapes {
            let mut usage = serde_json::json!({
                "prompt_tokens": 10,
                "completion_tokens": 1,
                "total_tokens": 11
            });
            usage
                .as_object_mut()
                .unwrap()
                .extend(cache_shape.as_object().unwrap().clone());
            let payload = serde_json::json!({
                "choices": [{
                    "delta": {"content": "ok"},
                    "finish_reason": "stop"
                }],
                "usage": usage
            });
            let input = format!("data: {payload}\n\ndata: [DONE]\n\n");
            let mut decoder = ChatCompletionsDecoder::with_reasoning_provider_and_cache_usage(
                None,
                None,
                Some(PromptCacheUsageFormat::Auto),
                false,
            );
            let mut events = Vec::new();
            for byte in input.as_bytes() {
                events.extend(decoder.push(&[*byte]).unwrap());
            }
            events.extend(decoder.finish().unwrap());

            assert!(events.contains(&ProviderEvent::Text("ok".into())));
            assert!(events.contains(&ProviderEvent::Done));
            let usage = events
                .iter()
                .find_map(|event| match event {
                    ProviderEvent::Finish {
                        usage: Some(usage), ..
                    } => Some(usage),
                    _ => None,
                })
                .unwrap();
            assert_eq!(usage.cached_prompt_tokens, None);
            assert_eq!(usage.cache_write_tokens, None);
            assert_eq!(usage.cache_usage(), CacheUsage::UNKNOWN);
        }
    }

    #[test]
    fn deepseek_hit_miss_contract_ignores_supplemental_openai_cache_details() {
        use crate::agent::stream::{CacheCount, CacheUsage};

        let supplemental_details = [
            serde_json::json!({"cached_tokens": null}),
            serde_json::json!({"cached_tokens": 5}),
            serde_json::json!({"cached_tokens": "malformed"}),
            serde_json::json!({"cached_tokens": 16, "cache_write_tokens": 99}),
        ];
        for details in supplemental_details {
            let usage = serde_json::json!({
                "prompt_tokens": 17,
                "completion_tokens": 9,
                "total_tokens": 26,
                "prompt_cache_hit_tokens": 5,
                "prompt_cache_miss_tokens": 12,
                "prompt_tokens_details": details
            });
            let text = serde_json::json!({
                "choices": [{
                    "delta": {"content": "ok"},
                    "finish_reason": null
                }]
            });
            let terminal_usage = serde_json::json!({"choices": [], "usage": usage});
            let input = format!("data: {text}\n\ndata: {terminal_usage}\n\ndata: [DONE]\n\n");
            let mut decoder = ChatCompletionsDecoder::with_reasoning_provider_and_cache_usage(
                None,
                None,
                Some(PromptCacheUsageFormat::HitMiss),
                false,
            );
            let mut events = Vec::new();
            for byte in input.as_bytes() {
                events.extend(decoder.push(&[*byte]).unwrap());
            }
            events.extend(decoder.finish().unwrap());

            assert!(events.contains(&ProviderEvent::Text("ok".into())));
            assert!(events.contains(&ProviderEvent::Done));
            let usage = events
                .iter()
                .find_map(|event| match event {
                    ProviderEvent::Usage(usage) => Some(usage),
                    _ => None,
                })
                .expect("usage-only terminal chunk must be retained");
            assert_eq!(usage.cached_prompt_tokens, Some(5));
            assert_eq!(usage.cache_write_tokens, None);
            assert_eq!(
                usage.cache_usage(),
                CacheUsage::new(
                    CacheCount::Reported(5),
                    CacheCount::Unknown,
                    CacheCount::Reported(12),
                )
            );
        }
    }

    #[test]
    fn chat_usage_decodes_only_complete_consistent_deepseek_cache_subsets() {
        let complete = serde_json::json!({
            "usage": {
                "prompt_tokens": 17,
                "completion_tokens": 9,
                "total_tokens": 26,
                "prompt_cache_hit_tokens": 5,
                "prompt_cache_miss_tokens": 12,
                "completion_tokens_details": {"reasoning_tokens": 4}
            }
        });
        let decoded = usage_from_chat_completions(&complete, Some(PromptCacheUsageFormat::HitMiss))
            .unwrap()
            .unwrap();
        assert_eq!(
            decoded,
            UsageInfo {
                prompt_tokens: 17,
                completion_tokens: 9,
                total_tokens: 26,
                cached_prompt_tokens: Some(5),
                cache_write_tokens: None,
                reasoning_tokens: Some(4),
                response_metadata: None,
                cache_usage_override: None,
            }
        );
        assert_eq!(
            decoded.cache_usage(),
            crate::agent::stream::CacheUsage::new(
                crate::agent::stream::CacheCount::Reported(5),
                crate::agent::stream::CacheCount::Unknown,
                crate::agent::stream::CacheCount::Reported(12),
            )
        );

        for usage in [
            serde_json::json!({
                "prompt_tokens": 17,
                "completion_tokens": 9,
                "total_tokens": 26,
                "prompt_cache_hit_tokens": 5
            }),
            serde_json::json!({
                "prompt_tokens": 17,
                "completion_tokens": 9,
                "total_tokens": 26,
                "prompt_cache_hit_tokens": 5,
                "prompt_cache_miss_tokens": 11
            }),
            serde_json::json!({
                "prompt_tokens": 17,
                "completion_tokens": 9,
                "total_tokens": 26,
                "prompt_cache_hit_tokens": "five",
                "prompt_cache_miss_tokens": 12
            }),
            serde_json::json!({
                "prompt_tokens": 17,
                "completion_tokens": 9,
                "total_tokens": 26,
                "prompt_cache_hit_tokens": 4294967296_u64,
                "prompt_cache_miss_tokens": 12
            }),
        ] {
            let error = usage_from_chat_completions(
                &serde_json::json!({"usage": usage}),
                Some(PromptCacheUsageFormat::HitMiss),
            )
            .unwrap_err();
            assert!(matches!(error, ProviderError::MalformedData(_)));
        }
    }

    #[test]
    fn resolved_deepseek_responses_uses_cached_input_details() {
        use crate::agent::stream::{CacheCount, CacheUsage};

        let provider = crate::config::ProviderConfig {
            google: None,
            tool_schema_policy: Default::default(),
            base_url: "https://api.deepseek.com/v1".into(),
            api_key: "${DEEPSEEK_API_KEY}".into(),
            protocol: ProviderProtocol::OpenAiResponses,
            prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
            models: vec!["deepseek-v4-flash".into()],
            timeout: crate::config::ProviderTimeoutConfig::default(),
        };
        let contract = crate::provider_contract::resolve_built_in_prompt_cache(
            "deepseek",
            &provider,
            "deepseek-v4-flash",
        );
        assert_eq!(
            contract.usage_format(),
            Some(PromptCacheUsageFormat::OpenAiDetails)
        );
        let response = serde_json::json!({
            "usage": {
                "input_tokens": 17,
                "input_tokens_details": {"cached_tokens": 5},
                "output_tokens": 9,
                "total_tokens": 26
            }
        });
        let usage = responses_usage(&response, None, contract.usage_format())
            .unwrap()
            .unwrap();
        assert_eq!(usage.cached_prompt_tokens, Some(5));
        assert_eq!(usage.cache_write_tokens, None);
        assert_eq!(
            usage.cache_usage(),
            CacheUsage::new(
                CacheCount::Reported(5),
                CacheCount::Unknown,
                CacheCount::Derived(12),
            )
        );
    }

    #[test]
    fn replayable_chat_reasoning_is_aggregate_byte_bounded() {
        let source = ProviderStateSourceV1::from_route(
            "deepseek",
            ProviderProtocol::ChatCompletions,
            "https://api.deepseek.com/v1",
        )
        .unwrap();
        let mut decoder = ChatCompletionsDecoder::with_reasoning_provider(
            Some("reasoning_content".into()),
            Some(source),
        );
        let fragment = "λ".repeat(MAX_CHAT_REASONING_BYTES / 4 + 1);
        assert!(fragment.len() < MAX_CHAT_REASONING_BYTES);
        assert!(fragment.len().saturating_mul(2) > MAX_CHAT_REASONING_BYTES);
        let event = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"reasoning_content\":{}}},\"finish_reason\":null}}]}}\n\n",
            serde_json::to_string(&fragment).unwrap()
        );
        assert!(event.len() < DEFAULT_SSE_EVENT_LIMIT);

        let events = decoder.push(event.as_bytes()).unwrap();
        assert!(matches!(
            events.as_slice(),
            [ProviderEvent::Reasoning(reasoning)] if reasoning == &fragment
        ));
        assert_eq!(decoder.reasoning_content.len(), fragment.len());

        let overflow = decoder.push(event.as_bytes()).unwrap();
        assert!(matches!(
            overflow.as_slice(),
            [ProviderEvent::Reasoning(reasoning)] if reasoning == &fragment
        ));
        assert_eq!(decoder.reasoning_content.len(), MAX_CHAT_REASONING_BYTES);
    }

    #[test]
    fn replayable_chat_reasoning_keeps_streaming_past_the_replay_cap() {
        let source = ProviderStateSourceV1::from_route(
            "deepseek",
            ProviderProtocol::ChatCompletions,
            "https://api.deepseek.com/v1",
        )
        .unwrap();
        let mut decoder = ChatCompletionsDecoder::with_reasoning_provider(
            Some("reasoning_content".into()),
            Some(source),
        );
        let fragment = "λ".repeat(MAX_CHAT_REASONING_BYTES / 4 + 1);
        let event = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"reasoning_content\":{}}},\"finish_reason\":null}}]}}\n\n",
            serde_json::to_string(&fragment).unwrap()
        );
        assert!(decoder.push(event.as_bytes()).is_ok());
        assert!(decoder.push(event.as_bytes()).is_ok());
        assert!(decoder.push(event.as_bytes()).is_ok());
        assert_eq!(decoder.reasoning_content.len(), MAX_CHAT_REASONING_BYTES);
    }

    #[test]
    fn chat_reasoning_replay_is_aggregate_budgeted_newest_first() {
        let request = first_party_request("mimo", "mimo-v2.6-pro", Some(ReasoningEffort::High));
        let source = test_state_source_for_request(&request, ProviderProtocol::ChatCompletions);
        let mut messages = vec![ChatMessage {
            role: "user".into(),
            content: crate::image_content::ModelContent::text("hello"),
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        }];
        let blob = "r".repeat(MAX_CHAT_REASONING_BYTES / 2);
        for index in 0..4usize {
            messages.push(ChatMessage {
                role: "assistant".into(),
                content: crate::image_content::ModelContent::text(""),
                tool_calls: Some(vec![crate::agent::client::ToolCallMsg {
                    id: format!("call-{index}"),
                    call_type: "function".into(),
                    function: crate::agent::client::FunctionCall {
                        name: "run_command".into(),
                        arguments: "{}".into(),
                        arguments_retrieved_spans: Vec::new(),
                    },
                }]),
                tool_call_id: None,
                response_items: vec![crate::agent::stream::ProviderResponseItem::ChatReasoning {
                    source: source.clone(),
                    content: blob.clone(),
                }],
            });
            messages.push(ChatMessage {
                role: "tool".into(),
                content: crate::image_content::ModelContent::text("ok"),
                tool_calls: None,
                tool_call_id: Some(format!("call-{index}")),
                response_items: Vec::new(),
            });
        }
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "mimo",
            "mimo-v2.6-pro",
            messages,
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );
        let body = chat_completions_json_for_test(&request);
        let mut total = 0usize;
        let mut newest_has_reasoning = false;
        for (index, message) in body["messages"].as_array().unwrap().iter().enumerate() {
            if let Some(reasoning) = message.get("reasoning_content").and_then(|v| v.as_str()) {
                total += reasoning.len();
                if index + 1 == body["messages"].as_array().unwrap().len() - 1 {
                    newest_has_reasoning = true;
                }
            }
        }
        assert!(
            total <= MAX_CHAT_REASONING_BYTES,
            "replayed reasoning must fit the request budget, got {total}"
        );
        assert!(newest_has_reasoning, "the newest replay must survive");
    }

    #[test]
    fn deepseek_and_mimo_chat_decoders_capture_reasoning_content_without_a_profile() {
        let input = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"  why\\n\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"λ  \",\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );

        for (provider, model) in [
            ("deepseek", "deepseek-v4-pro"),
            ("mimo", "mimo-v2.5-pro"),
            ("mimo", "mimo-v2.6-pro"),
        ] {
            let request = crate::request::PreparedModelRequest::new(
                crate::request::RequestKind::MainTurn,
                provider,
                model,
                Vec::new(),
                Vec::new(),
                crate::agent::client::ChatRequestOptions::default(),
            );
            let mut decoder = ProviderProtocol::ChatCompletions.adapter().decoder(
                &request,
                &ProviderStateSourceV1::for_test(
                    request.provider.clone(),
                    ProviderProtocol::ChatCompletions,
                ),
                test_contract_for_request(&request, ProviderProtocol::ChatCompletions),
                None,
            );
            let mut assembler = crate::agent::stream::AssistantTurnAssembler::new();
            for byte in input.as_bytes() {
                for event in decoder.push(&[*byte]).unwrap() {
                    assembler.push(&event).unwrap();
                }
            }
            for event in decoder.finish().unwrap() {
                assembler.push(&event).unwrap();
            }
            let turn = assembler.finish().unwrap();
            assert_eq!(turn.reasoning.as_deref(), Some("  why\nλ  "));
            assert_eq!(
                turn.response_items,
                vec![ProviderResponseItem::ChatReasoning {
                    source: ProviderStateSourceV1::for_test(
                        provider,
                        ProviderProtocol::ChatCompletions
                    ),
                    content: "  why\nλ  ".into(),
                }]
            );
        }
    }

    #[test]
    fn deepseek_final_reasoning_requires_complete_stop_and_preserves_mimo_behavior() {
        for (provider, model, finish, done, expected) in [
            ("deepseek", "deepseek-v4-pro", "stop", true, true),
            ("deepseek", "deepseek-v4-pro", "length", true, false),
            ("deepseek", "deepseek-v4-pro", "stop", false, false),
            ("mimo", "mimo-v2.5-pro", "stop", true, false),
        ] {
            let request = crate::request::PreparedModelRequest::new(
                crate::request::RequestKind::MainTurn,
                provider,
                model,
                Vec::new(),
                Vec::new(),
                crate::agent::client::ChatRequestOptions::default(),
            );
            let mut decoder = ProviderProtocol::ChatCompletions.adapter().decoder(
                &request,
                &ProviderStateSourceV1::for_test(provider, ProviderProtocol::ChatCompletions),
                test_contract_for_request(&request, ProviderProtocol::ChatCompletions),
                None,
            );
            let value = serde_json::json!({"choices": [{"delta": {
                "reasoning_content": "  final\n雪  ", "content": "answer"
            }, "finish_reason": finish}]});
            let mut input = format!("data: {value}\n\n");
            if done {
                input.push_str("data: [DONE]\n\n");
            }
            let mut events = decoder.push(input.as_bytes()).unwrap();
            events.extend(decoder.finish().unwrap());
            let items = events
                .iter()
                .filter_map(|event| match event {
                    ProviderEvent::ResponseItem(item) => Some(item),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                items.len(),
                usize::from(expected),
                "{provider}/{finish}/{done}"
            );
            if expected {
                assert_eq!(
                    items[0],
                    &ProviderResponseItem::ChatReasoning {
                        source: ProviderStateSourceV1::for_test(
                            provider,
                            ProviderProtocol::ChatCompletions
                        ),
                        content: "  final\n雪  ".into(),
                    }
                );
            }
        }
    }

    #[test]
    fn generic_chat_decoder_does_not_expose_provider_reasoning_content() {
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "openrouter",
            "model",
            Vec::new(),
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );
        let mut decoder = ProviderProtocol::ChatCompletions.adapter().decoder(
            &request,
            &ProviderStateSourceV1::for_test(
                request.provider.clone(),
                ProviderProtocol::ChatCompletions,
            ),
            None,
            None,
        );
        let events = decoder
            .push(b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"private\",\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
            .unwrap();
        assert_eq!(
            events,
            vec![
                ProviderEvent::Text("answer".into()),
                ProviderEvent::Finish {
                    reason: FinishReason::Stop,
                    usage: None,
                },
                ProviderEvent::Done,
            ]
        );
    }

    fn first_party_request(
        provider: &str,
        model: &str,
        effort: Option<ReasoningEffort>,
    ) -> crate::request::PreparedModelRequest {
        crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            provider,
            model,
            vec![ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text("hello"),
                tool_calls: None,
                tool_call_id: None,
                response_items: Vec::new(),
            }],
            Vec::new(),
            crate::agent::client::ChatRequestOptions {
                reasoning_effort: effort,
                reasoning_request_format: Some(ReasoningRequestFormat::ReasoningObject),
                reasoning_stream_field: None,
                tool_call_format: None,
            },
        )
    }

    #[test]
    fn astra_reasoning_serializes_supported_efforts_on_responses() {
        for provider in ["openai", "openai-codex"] {
            for effort in [
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max,
            ] {
                let request = first_party_request(provider, "gpt-6-astra", Some(effort));
                let bytes = openai_responses_bytes_for_test(&request).unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(body["model"], "gpt-6-astra");
                assert_eq!(body["reasoning"]["effort"], effort.to_string());
            }
        }
    }

    #[test]
    fn sol_61_reasoning_serializes_supported_efforts_on_responses() {
        for provider in ["openai", "openai-codex"] {
            for effort in [
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::XHigh,
                ReasoningEffort::Max,
            ] {
                let request = first_party_request(provider, "gpt-6.1-sol", Some(effort));
                let bytes = openai_responses_bytes_for_test(&request).unwrap();
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(body["model"], "gpt-6.1-sol");
                assert_eq!(body["reasoning"]["effort"], effort.to_string());
                assert_eq!(
                    body["include"],
                    serde_json::json!(["reasoning.encrypted_content"])
                );
                assert_eq!(body["store"], false);
            }
        }
    }

    #[test]
    fn chatgpt_plan_responses_body_sets_store_false_and_stream_true() {
        let request = first_party_request(
            "openai-chatgpt",
            "gpt-6.1-sol",
            Some(ReasoningEffort::Medium),
        );
        let body: serde_json::Value =
            serde_json::from_slice(&openai_responses_bytes_for_test(&request).unwrap()).unwrap();
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["model"], "gpt-6.1-sol");
        assert!(body.get("prompt_cache_key").is_none());
        assert!(body.get("max_output_tokens").is_none());
        assert!(body.get("prompt_cache_retention").is_none());
        assert!(body.get("temperature").is_none());
    }

    #[test]
    fn mimo_and_deepseek_chat_use_exact_thinking_contracts() {
        let mimo = first_party_request("mimo", "mimo-v2.5-pro", Some(ReasoningEffort::High));
        let mimo = chat_completions_json_for_test(&mimo);
        assert_eq!(mimo["thinking"]["type"], "enabled");
        assert!(mimo.get("reasoning").is_none());
        assert!(mimo.get("reasoning_effort").is_none());

        let deepseek =
            first_party_request("deepseek", "deepseek-v4-pro", Some(ReasoningEffort::XHigh));
        let deepseek = chat_completions_json_for_test(&deepseek);
        assert_eq!(deepseek["thinking"]["type"], "enabled");
        assert_eq!(deepseek["reasoning_effort"], "max");
        assert!(deepseek.get("reasoning").is_none());

        let disabled =
            first_party_request("deepseek", "deepseek-v4-flash", Some(ReasoningEffort::None));
        let disabled = chat_completions_json_for_test(&disabled);
        assert_eq!(disabled["thinking"]["type"], "disabled");
        assert!(disabled.get("reasoning_effort").is_none());
    }

    #[test]
    fn mimo_and_deepseek_responses_map_effort_and_exclude_openai_fields() {
        let mimo = first_party_request("mimo", "mimo-v2.5", Some(ReasoningEffort::Low));
        let mimo_bytes = openai_responses_bytes_for_test(&mimo).unwrap();
        let mimo: serde_json::Value = serde_json::from_slice(&mimo_bytes).unwrap();
        assert_eq!(mimo["reasoning"]["effort"], "high");
        assert!(mimo.get("include").is_none());
        assert!(mimo.get("store").is_none());
        assert!(mimo.get("prompt_cache_key").is_none());

        let deepseek =
            first_party_request("deepseek", "deepseek-v4-pro", Some(ReasoningEffort::XHigh));
        let deepseek_bytes = openai_responses_bytes_for_test(&deepseek).unwrap();
        let deepseek: serde_json::Value = serde_json::from_slice(&deepseek_bytes).unwrap();
        assert_eq!(deepseek["reasoning"]["effort"], "max");
        assert!(deepseek.get("include").is_none());
        assert!(deepseek.get("store").is_none());

        let unsupported =
            first_party_request("deepseek", "deepseek-v4-flash", Some(ReasoningEffort::None));
        assert!(matches!(
            openai_responses_bytes_for_test(&unsupported),
            Err(ProviderError::Protocol(message))
                if message.contains("does not support disabling reasoning")
        ));
    }

    #[test]
    fn first_party_responses_reject_unsupported_images_before_serialization() {
        let image = crate::image_content::normalize_rgba(1, 1, vec![10, 20, 30, 255]).unwrap();
        for (provider, model) in [("mimo", "mimo-v2.5-pro"), ("deepseek", "deepseek-v4-pro")] {
            let request = crate::request::PreparedModelRequest::new(
                crate::request::RequestKind::MainTurn,
                provider,
                model,
                vec![ChatMessage {
                    role: "user".into(),
                    content: crate::image_content::ModelContent::multimodal(
                        "inspect",
                        std::slice::from_ref(&image),
                    ),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                }],
                Vec::new(),
                crate::agent::client::ChatRequestOptions::default(),
            );
            assert!(matches!(
                openai_responses_bytes_for_test(&request),
                Err(ProviderError::Protocol(message))
                    if message.contains("does not support image input")
            ));
        }
    }

    #[test]
    fn direct_openai_cache_modes_are_exact_and_scoped() {
        let request = crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::MainTurn,
            "openai",
            "gpt-5.6-sol",
            vec![
                ChatMessage {
                    role: "system".into(),
                    content: crate::image_content::ModelContent::text("stable system"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "developer".into(),
                    content: crate::image_content::ModelContent::text("stable developer"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
                ChatMessage {
                    role: "user".into(),
                    content: crate::image_content::ModelContent::text("dynamic user"),
                    tool_calls: None,
                    tool_call_id: None,
                    response_items: Vec::new(),
                },
            ],
            Vec::new(),
            crate::agent::client::ChatRequestOptions::default(),
        );
        let source = test_state_source_for_request(&request, ProviderProtocol::OpenAiResponses);
        let contract = test_contract_for_request(&request, ProviderProtocol::OpenAiResponses);

        let implicit = OpenAiPromptCacheRequest::new(
            PromptCachePolicy::Automatic,
            Some("private-cache-key".into()),
        );
        let implicit: serde_json::Value = serde_json::from_slice(
            &serialize_openai_responses(&request, &source, contract, None, Some(&implicit))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(implicit["prompt_cache_key"], "private-cache-key");
        assert!(implicit.get("prompt_cache_options").is_none());
        assert!(implicit
            .to_string()
            .find("prompt_cache_breakpoint")
            .is_none());
        assert_eq!(implicit["store"], false);

        let stable = OpenAiPromptCacheRequest::new(
            PromptCachePolicy::StablePrefix,
            Some("private-cache-key".into()),
        )
        .with_stable_prefix_messages(2);
        let stable: serde_json::Value = serde_json::from_slice(
            &serialize_openai_responses(&request, &source, contract, None, Some(&stable)).unwrap(),
        )
        .unwrap();
        assert_eq!(stable["prompt_cache_options"]["mode"], "explicit");
        assert_eq!(
            stable["input"][1]["content"][0]["prompt_cache_breakpoint"]["mode"],
            "explicit"
        );
        assert!(stable["input"][0]
            .to_string()
            .find("prompt_cache_breakpoint")
            .is_none());
        assert!(stable["input"][2]
            .to_string()
            .find("prompt_cache_breakpoint")
            .is_none());

        let off = OpenAiPromptCacheRequest::new(PromptCachePolicy::Off, None);
        let off: serde_json::Value = serde_json::from_slice(
            &serialize_openai_responses(&request, &source, contract, None, Some(&off)).unwrap(),
        )
        .unwrap();
        assert!(off.get("prompt_cache_key").is_none());
        assert_eq!(off["prompt_cache_options"]["mode"], "explicit");
        assert!(off.to_string().find("prompt_cache_breakpoint").is_none());
    }

    fn assemble_responses_tool_turn(
        deltas: &[((usize, usize), &str)],
        message_text: &str,
    ) -> crate::agent::stream::AssembledAssistantTurn {
        let source =
            ProviderStateSourceV1::for_test("xai-oauth", ProviderProtocol::OpenAiResponses);
        let arguments = r#"{"path":"."}"#;
        let mut events = Vec::new();
        for ((output_index, content_index), delta) in deltas {
            events.push(serde_json::json!({
                "type": "response.output_text.delta",
                "output_index": output_index,
                "content_index": content_index,
                "delta": delta,
            }));
        }
        events.push(serde_json::json!({
            "type": "response.output_item.added",
            "output_index": 2,
            "item": {
                "type": "function_call",
                "call_id": "call-1",
                "name": "list_dir",
                "arguments": arguments,
            },
        }));
        events.push(serde_json::json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [
                    {
                        "id": "rs_1",
                        "type": "reasoning",
                        "encrypted_content": "opaque-encrypted",
                        "status": "completed"
                    },
                    {
                        "id": "msg_1",
                        "type": "message",
                        "role": "assistant",
                        "status": "completed",
                        "content": [{
                            "type": "output_text",
                            "text": message_text,
                            "annotations": []
                        }]
                    },
                    {
                        "id": "fc_1",
                        "type": "function_call",
                        "call_id": "call-1",
                        "name": "list_dir",
                        "arguments": arguments,
                        "status": "completed"
                    }
                ],
                "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5}
            }
        }));
        let body = events
            .into_iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>();
        let mut decoder = OpenAiResponsesDecoder::for_source(source, None);
        let mut assembler = crate::agent::stream::AssistantTurnAssembler::new();
        for event in decoder.push(body.as_bytes()).unwrap() {
            assembler.push(&event).unwrap();
        }
        for event in decoder.finish().unwrap() {
            assembler.push(&event).unwrap();
        }
        assembler.finish().unwrap()
    }

    fn assistant_from_turn(turn: crate::agent::stream::AssembledAssistantTurn) -> ChatMessage {
        let calls = turn.tool_calls;
        ChatMessage {
            role: "assistant".into(),
            content: crate::image_content::ModelContent::text(turn.content)
                .with_retrieved_spans(turn.retrieved_spans),
            tool_calls: (!calls.is_empty()).then(|| {
                calls
                    .into_iter()
                    .map(|call| crate::agent::client::ToolCallMsg {
                        id: call.id,
                        call_type: "function".into(),
                        function: crate::agent::client::FunctionCall {
                            name: call.name,
                            arguments: call.arguments,
                            arguments_retrieved_spans: call.arguments_retrieved_spans,
                        },
                    })
                    .collect()
            }),
            tool_call_id: None,
            response_items: turn.response_items,
        }
    }

    fn replay_responses_turn(message: &ChatMessage) -> Result<(), ProviderError> {
        let source =
            ProviderStateSourceV1::for_test("xai-oauth", ProviderProtocol::OpenAiResponses);
        response_output_items_for_replay(message, &source).map(|_| ())
    }

    #[test]
    fn responses_tool_turn_matching_output_text_replays() {
        let message_text = "Listing the workspace.";
        let turn = assemble_responses_tool_turn(&[((1, 0), message_text)], message_text);
        assert_eq!(turn.finish_reason, FinishReason::ToolCalls);
        assert_eq!(turn.content, message_text);
        let message = assistant_from_turn(turn);
        replay_responses_turn(&message).expect("matching deltas replay");
    }

    #[test]
    fn responses_tool_turn_uncovered_output_text_replays_completed_message() {
        let message_text = "Listing the workspace.";
        let turn = assemble_responses_tool_turn(
            &[
                ((0, 0), "uncovered reasoning prose"),
                ((1, 1), "extra part"),
            ],
            message_text,
        );
        assert_eq!(turn.finish_reason, FinishReason::ToolCalls);
        let message = assistant_from_turn(turn);
        let stored = message.content.as_str().map(str::to_string);
        if let Err(error) = replay_responses_turn(&message) {
            panic!("replay rejected completed message text: {error}; canonical={stored:?}");
        }
        assert_eq!(message.content.as_str(), Some(message_text));
        let stored = message.content.as_str().unwrap();
        assert!(!stored.contains("uncovered"));
        assert!(!stored.contains("extra part"));
    }
}

#[cfg(test)]
mod native_replay_tests {
    use super::*;
    use crate::agent::stream::AssistantTurnAssembler;
    use serde_json::json;

    fn request() -> crate::request::PreparedModelRequest {
        crate::request::PreparedModelRequest::new(
            crate::request::RequestKind::Compatibility,
            "anthropic",
            "claude-test",
            vec![ChatMessage {
                role: "user".into(),
                content: crate::image_content::ModelContent::text("read input"),
                tool_calls: None,
                tool_call_id: None,
                response_items: vec![],
            }],
            vec![],
            Default::default(),
        )
    }

    #[test]
    fn native_anthropic_decoder_and_serializer_preserve_signed_tool_continuation() {
        let mut request = request();
        let mut source =
            ProviderStateSourceV1::for_test("anthropic", ProviderProtocol::AnthropicMessages);
        source.credential_sha256 = Some("credential-identity".into());
        let mut decoder = AnthropicMessagesDecoder::for_request(None, &request, &source);
        let frames = [
            json!({"type":"message_start","message":{"content":[],"usage":{"input_tokens":5,"output_tokens":0}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"opaque-signature"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"redacted_thinking","data":"opaque-redacted"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu-1","name":"read_file","input":{}}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"input.txt\"}"}}),
            json!({"type":"content_block_stop","index":2}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}),
            json!({"type":"message_stop"}),
        ];
        let mut assembler = AssistantTurnAssembler::new();
        for frame in frames {
            let data = format!("data: {frame}\n\n");
            for event in decoder.push(data.as_bytes()).unwrap() {
                assembler.push(&event).unwrap();
            }
        }
        let turn = assembler.finish().unwrap();
        assert_eq!(turn.response_items.len(), 1);
        let restored: Vec<ProviderResponseItem> =
            serde_json::from_slice(&serde_json::to_vec(&turn.response_items).unwrap()).unwrap();
        request.messages.push(ChatMessage {
            role: "assistant".into(),
            content: crate::image_content::ModelContent::text(turn.content),
            tool_calls: Some(
                turn.tool_calls
                    .into_iter()
                    .map(|call| crate::agent::client::ToolCallMsg {
                        id: call.id,
                        call_type: "function".into(),
                        function: crate::agent::client::FunctionCall {
                            arguments_retrieved_spans: Vec::new(),
                            name: call.name,
                            arguments: call.arguments,
                        },
                    })
                    .collect(),
            ),
            tool_call_id: None,
            response_items: restored,
        });
        request.messages.push(ChatMessage {
            role: "tool".into(),
            content: crate::image_content::ModelContent::text("file bytes"),
            tool_calls: None,
            tool_call_id: Some("toolu-1".into()),
            response_items: vec![],
        });
        let wire: serde_json::Value = serde_json::from_slice(
            &serialize_anthropic_messages_on_route(&request, Some(&source)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            wire["messages"][1]["content"][0],
            json!({"type":"thinking","thinking":"","signature":"opaque-signature"})
        );
        assert_eq!(
            wire["messages"][1]["content"][1],
            json!({"type":"redacted_thinking","data":"opaque-redacted"})
        );
        assert_eq!(
            wire["messages"][1]["content"][2]["input"],
            json!({"path":"input.txt"})
        );
        let canonical = serde_json::to_vec(&request.messages).unwrap();
        request.messages[0].content = crate::image_content::ModelContent::text("changed prefix");
        let prepared = ProviderProtocol::AnthropicMessages
            .adapter()
            .prepare(&request, &source, None, None, None)
            .unwrap();
        let (wire, diagnostics) = crate::provider_replay::prepare_outbound(
            &prepared.body,
            &prepared.replay,
            &crate::provider_filter::current(),
        )
        .unwrap();
        assert_eq!(diagnostics.len(), 1);
        assert!(!String::from_utf8(wire)
            .unwrap()
            .contains("opaque-signature"));
        request.messages[0].content = crate::image_content::ModelContent::text("read input");
        assert_eq!(serde_json::to_vec(&request.messages).unwrap(), canonical);
        source.credential_sha256 = Some("other-account".into());
        let prepared = ProviderProtocol::AnthropicMessages
            .adapter()
            .prepare(&request, &source, None, None, None)
            .unwrap();
        assert_eq!(prepared.diagnostics.len(), 1);
        assert!(!String::from_utf8(prepared.body)
            .unwrap()
            .contains("opaque-redacted"));
    }

    #[test]
    fn native_anthropic_never_publishes_replay_on_incomplete_stream() {
        let request = request();
        let source =
            ProviderStateSourceV1::for_test("anthropic", ProviderProtocol::AnthropicMessages);
        let mut decoder = AnthropicMessagesDecoder::for_request(None, &request, &source);
        let events=decoder.push(b"data: {\"type\":\"message_start\",\"message\":{\"content\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"partial\"}}\n\n").unwrap();
        assert!(!events
            .iter()
            .any(|event| matches!(event, ProviderEvent::ResponseItem(_))));
        assert!(!decoder
            .finish()
            .unwrap()
            .iter()
            .any(|event| matches!(event, ProviderEvent::ResponseItem(_))));
    }

    fn decode_responses_stream(input: &[u8]) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut decoder = OpenAiResponsesDecoder::with_request_id_for_test("req-xai");
        let mut events = Vec::new();
        for byte in input {
            events.extend(decoder.push(&[*byte])?);
        }
        events.extend(decoder.finish()?);
        Ok(events)
    }

    #[test]
    fn responses_decoder_accepts_xai_completed_shape_done_keepalives_and_unknown_events() {
        let input = concat!(
            ": ping\n\n",
            "event: ping\ndata: {\"type\":\"ping\"}\n\n",
            "data:\n\n",
            "event: response.created\n",
            "data: {\"sequence_number\":0,\"type\":\"response.created\",\"response\":{\"id\":\"resp-xai\",\"model\":\"grok-4.7\",\"status\":\"in_progress\",\"output\":[],\"usage\":null}}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"hé\"}\n\n",
            "event: response.output_text.annotation.added\n",
            "data: {\"type\":\"response.output_text.annotation.added\",\"annotation\":{\"type\":\"url_citation\"}}\n\n",
            "event: response.metadata.updated\n",
            "data: {\"type\":\"response.metadata.updated\"}\n\n",
            "event: response.completed\n",
            "data: {\"sequence_number\":66,\"type\":\"response.completed\",\"response\":{\"id\":\"resp-xai\",\"status\":\"completed\",\"usage\":{\"input_tokens\":12,\"input_tokens_details\":{\"cached_tokens\":8},\"output_tokens\":3,\"output_tokens_details\":{\"reasoning_tokens\":1},\"total_tokens\":15,\"cost_in_usd_ticks\":1}}}\n\n",
            "data: [DONE]\n\n"
        );
        let events = decode_responses_stream(input.as_bytes()).expect("xAI stream must decode");
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ProviderEvent::Text(text) if text == "hé")),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ProviderEvent::Done)),
            "{events:?}"
        );
        let usage = events.iter().find_map(|event| match event {
            ProviderEvent::Finish {
                usage: Some(usage), ..
            } => Some(usage),
            _ => None,
        });
        let usage = usage.expect("completed usage");
        assert_eq!(usage.prompt_tokens, 12);
        assert_eq!(usage.cached_prompt_tokens, Some(8));
        assert_eq!(usage.completion_tokens, 3);
    }

    #[test]
    fn responses_decoder_accepts_done_sentinel_after_completed() {
        let input = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"ok\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n",
            "data: [DONE]\n\n"
        );
        let events = decode_responses_stream(input.as_bytes()).expect("[DONE] must be ignored");
        assert!(events
            .iter()
            .any(|event| matches!(event, ProviderEvent::Done)));
    }

    #[test]
    fn responses_decoder_reuses_created_model_when_completed_omits_it() {
        let input = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp-xai\",\"model\":\"grok-4.7\",\"status\":\"in_progress\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"ok\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-xai\",\"status\":\"completed\",\"usage\":{\"input_tokens\":4,\"output_tokens\":1,\"total_tokens\":5}}}\n\n"
        );
        let events = decode_responses_stream(input.as_bytes())
            .expect("completed event without model must reuse created metadata");
        let metadata = events.iter().find_map(|event| match event {
            ProviderEvent::Finish {
                usage: Some(usage), ..
            } => usage.response_metadata.as_ref(),
            _ => None,
        });
        assert_eq!(metadata.map(|value| value.model()), Some("grok-4.7"));
    }

    #[test]
    fn responses_decoder_truncated_stream_stays_premature_eof() {
        let mut decoder = OpenAiResponsesDecoder::new();
        let events = decoder
            .push(b"data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"partial\"}\n\n")
            .unwrap();
        let mut assembler = crate::agent::stream::AssistantTurnAssembler::new();
        for event in events {
            assembler.push(&event).unwrap();
        }
        decoder.finish().unwrap();
        assert_eq!(assembler.finish().unwrap_err(), ProviderError::PrematureEof);
    }
}
