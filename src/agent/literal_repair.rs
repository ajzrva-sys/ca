use crate::agent::client::ToolDef;
use crate::agent::stream::{FinishReason, ProviderError, ProviderEvent};
use crate::prose_recovery::{
    looks_like_potential_tool_frame, repaired_call_id, try_repair_literal_tool_calls,
    try_repair_tool_arguments, RepairTool,
};
use std::collections::BTreeMap;

const MAX_REPAIR_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub(crate) struct LiteralRepairNormalizer {
    tools: Vec<(String, serde_json::Value)>,
    text: String,
    buffering_text: bool,
    saw_native_tool: bool,
    native_calls: BTreeMap<usize, NativeCall>,
}

#[derive(Debug)]
struct NativeCall {
    name: String,
    arguments: String,
}

impl LiteralRepairNormalizer {
    pub(crate) fn new(tools: &[ToolDef]) -> Self {
        Self {
            tools: tools
                .iter()
                .map(|tool| (tool.function.name.clone(), tool.function.parameters.clone()))
                .collect(),
            text: String::new(),
            buffering_text: false,
            saw_native_tool: false,
            native_calls: BTreeMap::new(),
        }
    }

    fn repair_tools(&self) -> Vec<RepairTool<'_>> {
        self.tools
            .iter()
            .map(|(name, schema)| RepairTool { name, schema })
            .collect()
    }

    pub(crate) fn normalize(
        &mut self,
        event: ProviderEvent,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        match event {
            ProviderEvent::Text(text) => self.normalize_text(text),
            ProviderEvent::ToolCallStart { index, id, name } => {
                let mut events = self.flush_text();
                self.saw_native_tool = true;
                self.native_calls.insert(
                    index,
                    NativeCall {
                        name: name.clone(),
                        arguments: String::new(),
                    },
                );
                events.push(ProviderEvent::ToolCallStart { index, id, name });
                Ok(events)
            }
            ProviderEvent::ToolCallArg { index, arg } => {
                if let Some(call) = self.native_calls.get_mut(&index) {
                    if call.arguments.len().saturating_add(arg.len()) > MAX_REPAIR_BUFFER_BYTES {
                        return Err(ProviderError::Protocol(
                            "tool arguments exceeded the repair bound".into(),
                        ));
                    }
                    call.arguments.push_str(&arg);
                    return Ok(Vec::new());
                }
                Ok(vec![ProviderEvent::ToolCallArg { index, arg }])
            }
            ProviderEvent::Finish { reason, usage } => self.finish(reason, usage),
            other => Ok(vec![other]),
        }
    }

    fn normalize_text(&mut self, text: String) -> Result<Vec<ProviderEvent>, ProviderError> {
        if self.saw_native_tool {
            return Ok(vec![ProviderEvent::Text(text)]);
        }
        if self.buffering_text || looks_like_potential_tool_frame(&format!("{}{text}", self.text)) {
            if self.text.len().saturating_add(text.len()) > MAX_REPAIR_BUFFER_BYTES {
                let mut events = self.flush_text();
                events.push(ProviderEvent::Text(text));
                return Ok(events);
            }
            self.buffering_text = true;
            self.text.push_str(&text);
            return Ok(Vec::new());
        }
        Ok(vec![ProviderEvent::Text(text)])
    }

    fn flush_text(&mut self) -> Vec<ProviderEvent> {
        self.buffering_text = false;
        let text = std::mem::take(&mut self.text);
        if text.is_empty() {
            Vec::new()
        } else {
            vec![ProviderEvent::Text(text)]
        }
    }

    fn finish(
        &mut self,
        reason: FinishReason,
        usage: Option<crate::agent::stream::UsageInfo>,
    ) -> Result<Vec<ProviderEvent>, ProviderError> {
        if self.saw_native_tool {
            let tools = self.repair_tools();
            let mut events = Vec::new();
            for (index, call) in &self.native_calls {
                let arguments = crate::agent::stream::normalized_tool_arguments(&call.arguments)
                    .ok()
                    .or_else(|| try_repair_tool_arguments(&call.name, &call.arguments, &tools))
                    .unwrap_or_else(|| call.arguments.clone());
                events.push(ProviderEvent::ToolCallArg {
                    index: *index,
                    arg: arguments,
                });
            }
            events.push(ProviderEvent::Finish { reason, usage });
            return Ok(events);
        }
        if !self.buffering_text && self.text.is_empty() {
            return Ok(vec![ProviderEvent::Finish { reason, usage }]);
        }
        let text = std::mem::take(&mut self.text);
        self.buffering_text = false;
        if matches!(
            reason,
            FinishReason::Length | FinishReason::ContentFilter | FinishReason::Other(_)
        ) {
            let mut events = Vec::new();
            if !text.is_empty() {
                events.push(ProviderEvent::Text(text));
            }
            events.push(ProviderEvent::Finish { reason, usage });
            return Ok(events);
        }
        if let Some(repair) = try_repair_literal_tool_calls(&text, &self.repair_tools()) {
            let mut events = Vec::new();
            if !repair.remainder.is_empty() {
                events.push(ProviderEvent::Text(repair.remainder));
            }
            for (index, call) in repair.calls.into_iter().enumerate() {
                events.push(ProviderEvent::ToolCallStart {
                    index,
                    id: repaired_call_id(index),
                    name: call.name,
                });
                events.push(ProviderEvent::ToolCallArg {
                    index,
                    arg: call.arguments,
                });
            }
            events.push(ProviderEvent::Finish {
                reason: FinishReason::ToolCalls,
                usage,
            });
            return Ok(events);
        }
        let mut events = Vec::new();
        if !text.is_empty() {
            events.push(ProviderEvent::Text(text));
        }
        events.push(ProviderEvent::Finish { reason, usage });
        Ok(events)
    }
}

pub(crate) fn repair_assembled_turn(
    turn: &mut crate::agent::stream::AssembledAssistantTurn,
    tools: &[ToolDef],
) -> bool {
    let repair_tools = tools
        .iter()
        .map(|tool| RepairTool {
            name: tool.function.name.as_str(),
            schema: &tool.function.parameters,
        })
        .collect::<Vec<_>>();
    if turn.tool_calls.is_empty() {
        let Some(repair) = try_repair_literal_tool_calls(&turn.content, &repair_tools) else {
            return false;
        };
        turn.content = repair.remainder;
        turn.tool_calls = repair
            .calls
            .into_iter()
            .enumerate()
            .map(|(index, call)| crate::agent::stream::AssembledToolCall {
                index,
                id: repaired_call_id(index),
                name: call.name,
                arguments: call.arguments,
                arguments_retrieved_spans: Vec::new(),
            })
            .collect();
        turn.finish_reason = FinishReason::ToolCalls;
        return true;
    }
    let mut repaired = false;
    for call in &mut turn.tool_calls {
        if crate::agent::stream::normalized_tool_arguments(&call.arguments).is_ok() {
            continue;
        }
        let Some(arguments) = try_repair_tool_arguments(&call.name, &call.arguments, &repair_tools)
        else {
            continue;
        };
        call.arguments = arguments;
        if !crate::prose_recovery::is_repaired_call_id(&call.id) {
            call.id = repaired_call_id(call.index);
        }
        repaired = true;
    }
    repaired
}

pub(crate) fn turn_was_repaired(turn: &crate::agent::stream::AssembledAssistantTurn) -> bool {
    turn.tool_calls
        .iter()
        .any(|call| crate::prose_recovery::is_repaired_call_id(&call.id))
}
