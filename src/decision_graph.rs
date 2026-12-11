use crate::agent::registry::ToolRegistry;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

const MAX_NODES: usize = 8;
const MAX_NATIVE_STEPS: u8 = 8;
const MAX_CERTIFICATE_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Perm {
    Allow,
    Ask,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Guard {
    PreviousSuccess,
    ReceiptExitZero { node: String },
    FileExists { path: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub tool: String,
    pub arguments: Value,
    pub predecessors: Vec<String>,
    pub guard: Guard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionGraph {
    pub nodes: Vec<Node>,
    pub hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Certificate {
    pub graph_hash: String,
    pub node_id: String,
    pub predecessor_receipt_hash: String,
    pub argument_hash: String,
    pub receipt_hash: String,
    pub skipped_callback_id: String,
}

impl Certificate {
    pub fn audit_line(&self) -> String {
        json!({
            "graph_hash": self.graph_hash,
            "node_id": self.node_id,
            "predecessor_receipt_hash": self.predecessor_receipt_hash,
            "argument_hash": self.argument_hash,
            "receipt_hash": self.receipt_hash,
            "skipped_callback_id": self.skipped_callback_id,
        })
        .to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingCertificate {
    graph_hash: String,
    node_id: String,
    predecessor_receipt_hash: String,
    argument_hash: String,
    skipped_callback_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Receipt {
    hash: String,
    ok: bool,
    exit_code: Option<i32>,
}

#[derive(Clone, Debug)]
pub struct NativeCall {
    pub node_id: String,
    pub tool: String,
    pub arguments: Value,
    pub tool_call_id: String,
}

#[derive(Clone, Debug, Default)]
pub struct Controller {
    graph: Option<DecisionGraph>,
    source_hash: Option<String>,
    completed: BTreeMap<String, Receipt>,
    dispatched: BTreeSet<String>,
    external: Vec<Receipt>,
    seen: BTreeSet<String>,
    pending: BTreeMap<String, PendingCertificate>,
    native_steps: u8,
}

impl Controller {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn sync_graph(&mut self, assistant_text: &str) {
        if !assistant_text.contains("\"edg\"") {
            return;
        }
        let hash = hex_sha256(assistant_text.as_bytes());
        if self.source_hash.as_deref() == Some(hash.as_str()) {
            return;
        }
        self.source_hash = Some(hash);
        self.graph = parse_edg(assistant_text);
        self.completed.clear();
        self.dispatched.clear();
        self.pending.clear();
        self.native_steps = 0;
    }

    pub fn observe_tool(
        &mut self,
        tool_call_id: &str,
        tool: &str,
        ok: bool,
        exit_code: Option<i32>,
    ) -> Option<Certificate> {
        if !self.seen.insert(tool_call_id.to_string()) {
            return None;
        }
        let receipt = Receipt {
            hash: hex_sha256(format!("{tool}\n{ok}\n{exit_code:?}\n{tool_call_id}").as_bytes()),
            ok,
            exit_code,
        };
        if let Some(pending) = self.pending.remove(tool_call_id) {
            self.dispatched.remove(&pending.node_id);
            self.completed
                .insert(pending.node_id.clone(), receipt.clone());
            return Some(Certificate {
                graph_hash: pending.graph_hash,
                node_id: pending.node_id,
                predecessor_receipt_hash: pending.predecessor_receipt_hash,
                argument_hash: pending.argument_hash,
                receipt_hash: receipt.hash,
                skipped_callback_id: pending.skipped_callback_id,
            });
        }
        self.external.push(receipt);
        None
    }

    pub fn step<P, F>(&mut self, permission: P, file_exists: F) -> Option<NativeCall>
    where
        P: Fn(&str, &Value) -> Perm,
        F: Fn(&str) -> bool,
    {
        if self.native_steps >= MAX_NATIVE_STEPS {
            return None;
        }
        let graph = self.graph.clone()?;
        let eligible = graph
            .nodes
            .iter()
            .filter(|node| self.eligible(node, &file_exists))
            .map(|node| node.id.clone())
            .collect::<Vec<_>>();
        let [only] = eligible.as_slice() else {
            return None;
        };
        let node = graph.nodes.iter().find(|node| node.id == *only)?.clone();
        if permission(&node.tool, &node.arguments) != Perm::Allow {
            return None;
        }
        self.native_steps = self.native_steps.saturating_add(1);
        let tool_call_id = format!("edg-{}-{}", node.id, self.native_steps);
        self.dispatched.insert(node.id.clone());
        self.pending.insert(
            tool_call_id.clone(),
            PendingCertificate {
                graph_hash: graph.hash,
                node_id: node.id.clone(),
                predecessor_receipt_hash: self.predecessor_hash(&node),
                argument_hash: hex_sha256(
                    serde_json::to_string(&node.arguments)
                        .unwrap_or_default()
                        .as_bytes(),
                ),
                skipped_callback_id: format!("slow-{tool_call_id}"),
            },
        );
        Some(NativeCall {
            node_id: node.id,
            tool: node.tool,
            arguments: node.arguments,
            tool_call_id,
        })
    }

    pub fn abandon(&mut self, tool_call_id: &str) {
        if let Some(pending) = self.pending.remove(tool_call_id) {
            self.dispatched.remove(&pending.node_id);
            self.native_steps = self.native_steps.saturating_sub(1);
        }
    }

    fn eligible<F>(&self, node: &Node, file_exists: &F) -> bool
    where
        F: Fn(&str) -> bool,
    {
        if self.completed.contains_key(&node.id) || self.dispatched.contains(&node.id) {
            return false;
        }
        if !node
            .predecessors
            .iter()
            .all(|pred| self.completed.contains_key(pred))
        {
            return false;
        }
        self.guard_ok(node, file_exists)
    }

    fn guard_ok<F>(&self, node: &Node, file_exists: &F) -> bool
    where
        F: Fn(&str) -> bool,
    {
        match &node.guard {
            Guard::PreviousSuccess => {
                if node.predecessors.is_empty() {
                    self.external.last().is_some_and(|receipt| receipt.ok)
                } else {
                    node.predecessors
                        .iter()
                        .all(|pred| self.completed.get(pred).is_some_and(|receipt| receipt.ok))
                }
            }
            Guard::ReceiptExitZero { node: waited } => self
                .completed
                .get(waited)
                .is_some_and(|receipt| receipt.exit_code == Some(0)),
            Guard::FileExists { path } => file_exists(path),
        }
    }

    fn predecessor_hash(&self, node: &Node) -> String {
        if node.predecessors.is_empty() {
            return self
                .external
                .last()
                .map(|receipt| receipt.hash.clone())
                .unwrap_or_else(|| hex_sha256(b"none"));
        }
        let mut blob = String::new();
        for pred in &node.predecessors {
            if let Some(receipt) = self.completed.get(pred) {
                blob.push_str(&receipt.hash);
            }
        }
        hex_sha256(blob.as_bytes())
    }
}

pub fn parse_edg(text: &str) -> Option<DecisionGraph> {
    let value = edg_value(text)?;
    let raw = value.get("edg")?.as_array()?;
    if raw.is_empty() || raw.len() > MAX_NODES {
        return None;
    }
    let mut nodes = Vec::new();
    let mut ids = BTreeSet::new();
    for item in raw {
        let parsed: RawNode = serde_json::from_value(item.clone()).ok()?;
        if !ids.insert(parsed.id.clone()) || parsed.id.len() > 64 || parsed.id.is_empty() {
            return None;
        }
        if has_placeholder(&parsed.arguments) {
            return None;
        }
        let guard = parse_guard(&parsed.guard)?;
        if ToolRegistry::builtins()
            .validate(&parsed.tool, &parsed.arguments)
            .is_err()
        {
            return None;
        }
        nodes.push(Node {
            id: parsed.id,
            tool: parsed.tool,
            arguments: parsed.arguments,
            predecessors: parsed.predecessors,
            guard,
        });
    }
    if !predecessors_known(&nodes) || !acyclic(&nodes) {
        return None;
    }
    let hash = hex_sha256(&serde_json::to_vec(raw).ok()?);
    Some(DecisionGraph { nodes, hash })
}

pub fn append_certificate_line(dir: &Path, line: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join("decision-certificates.jsonl");
    if path.is_file() && path.metadata()?.len() >= MAX_CERTIFICATE_BYTES {
        return Ok(());
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut handle = options.open(path)?;
    writeln!(handle, "{line}")?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNode {
    id: String,
    tool: String,
    arguments: Value,
    #[serde(default)]
    predecessors: Vec<String>,
    guard: String,
}

fn parse_guard(text: &str) -> Option<Guard> {
    if text == "previous_success" {
        return Some(Guard::PreviousSuccess);
    }
    if let Some(path) = text.strip_prefix("file_exists:") {
        if path.is_empty()
            || path.len() > 200
            || path.starts_with('/')
            || path.starts_with('\\')
            || path
                .split(['/', '\\'])
                .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return None;
        }
        return Some(Guard::FileExists {
            path: path.to_string(),
        });
    }
    if let Some(node) = text.strip_prefix("receipt_exit_zero:") {
        if node.is_empty() || node.len() > 64 {
            return None;
        }
        return Some(Guard::ReceiptExitZero {
            node: node.to_string(),
        });
    }
    None
}

fn predecessors_known(nodes: &[Node]) -> bool {
    let ids = nodes
        .iter()
        .map(|node| node.id.as_str())
        .collect::<BTreeSet<_>>();
    nodes.iter().all(|node| {
        node.predecessors
            .iter()
            .all(|pred| ids.contains(pred.as_str()) && pred != &node.id)
    })
}

fn acyclic(nodes: &[Node]) -> bool {
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    fn walk(
        id: &str,
        nodes: &[Node],
        visiting: &mut BTreeSet<String>,
        visited: &mut BTreeSet<String>,
    ) -> bool {
        if visited.contains(id) {
            return true;
        }
        if !visiting.insert(id.to_string()) {
            return false;
        }
        if let Some(node) = nodes.iter().find(|node| node.id == id) {
            for pred in &node.predecessors {
                if !walk(pred, nodes, visiting, visited) {
                    return false;
                }
            }
        }
        visiting.remove(id);
        visited.insert(id.to_string());
        true
    }
    nodes
        .iter()
        .all(|node| walk(&node.id, nodes, &mut visiting, &mut visited))
}

fn has_placeholder(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => {
            let trimmed = text.trim();
            trimmed == "..."
                || trimmed.contains("{{")
                || trimmed.contains("}}")
                || (trimmed.starts_with('<') && trimmed.ends_with('>') && trimmed.len() > 2)
        }
        Value::Array(items) => items.iter().any(has_placeholder),
        Value::Object(map) => map.values().any(has_placeholder),
        _ => false,
    }
}

fn edg_value(text: &str) -> Option<Value> {
    let bytes = text.as_bytes();
    let mut start = 0_usize;
    let mut found = None;
    while let Some(offset) = text[start..].find('{') {
        let open = start + offset;
        let mut depth = 0_i32;
        for (index, byte) in bytes.iter().enumerate().skip(open) {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        if let Ok(value) = serde_json::from_slice::<Value>(&bytes[open..=index]) {
                            if value.get("edg").is_some() {
                                found = Some(value);
                            }
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
        start = open + 1;
    }
    found
}

fn hex_sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_node(id: &str, predecessors: &[&str], guard: &str) -> Value {
        json!({
            "id": id,
            "tool": "write_file",
            "arguments": {"path": format!("{id}.py"), "content": "print(1)\n"},
            "predecessors": predecessors,
            "guard": guard,
        })
    }

    fn graph(nodes: Vec<Value>) -> String {
        json!({"edg": nodes}).to_string()
    }

    fn allow(_: &str, _: &Value) -> Perm {
        Perm::Allow
    }

    fn ask(_: &str, _: &Value) -> Perm {
        Perm::Ask
    }

    fn present(_: &str) -> bool {
        true
    }

    fn absent(_: &str) -> bool {
        false
    }

    #[test]
    fn one_allowed_node_skips_the_model_and_records_a_certificate() {
        let mut controller = Controller::default();
        controller.observe_tool("model-1", "read_file", true, None);
        controller.sync_graph(&graph(vec![write_node(
            "write_file",
            &[],
            "previous_success",
        )]));
        let call = controller.step(allow, present).expect("native call");
        assert_eq!(call.tool, "write_file");
        let certificate = controller
            .observe_tool(&call.tool_call_id, &call.tool, true, None)
            .expect("certificate");
        let line = certificate.audit_line();
        assert_eq!(certificate.argument_hash.len(), 64);
        assert_eq!(certificate.receipt_hash.len(), 64);
        assert!(!line.contains("print(1)"));
        assert!(line.contains(&certificate.skipped_callback_id));
    }

    #[test]
    fn second_node_waits_for_the_first_receipt() {
        let mut controller = Controller::default();
        controller.observe_tool("model-1", "read_file", true, None);
        controller.sync_graph(&graph(vec![
            write_node("write_file", &[], "previous_success"),
            write_node("run_tests", &["write_file"], "previous_success"),
        ]));
        let first = controller.step(allow, present).expect("first node");
        assert_eq!(first.node_id, "write_file");
        assert!(controller.step(allow, present).is_none());
        controller.observe_tool(&first.tool_call_id, &first.tool, true, None);
        let second = controller.step(allow, present).expect("second node");
        assert_eq!(second.node_id, "run_tests");
    }

    #[test]
    fn missing_file_or_ask_wakes_the_model() {
        let mut missing = Controller::default();
        missing.observe_tool("model-1", "read_file", true, None);
        missing.sync_graph(&graph(vec![write_node(
            "write_file",
            &[],
            "file_exists:main.py",
        )]));
        assert!(missing.step(allow, absent).is_none());

        let mut asked = Controller::default();
        asked.observe_tool("model-1", "read_file", true, None);
        asked.sync_graph(&graph(vec![write_node(
            "write_file",
            &[],
            "previous_success",
        )]));
        assert!(asked.step(ask, present).is_none());
    }

    #[test]
    fn finished_graph_wakes_the_model_once() {
        let mut controller = Controller::default();
        controller.observe_tool("model-1", "read_file", true, None);
        controller.sync_graph(&graph(vec![write_node(
            "write_file",
            &[],
            "previous_success",
        )]));
        let call = controller.step(allow, present).unwrap();
        controller.observe_tool(&call.tool_call_id, &call.tool, true, None);
        assert!(controller.step(allow, present).is_none());
    }

    #[test]
    fn placeholder_or_cycle_drops_the_graph() {
        let placeholder = json!({
            "edg": [{
                "id": "write_file",
                "tool": "write_file",
                "arguments": {"path": "main.py", "content": "{{code}}"},
                "predecessors": [],
                "guard": "previous_success"
            }]
        })
        .to_string();
        assert!(parse_edg(&placeholder).is_none());
        let cycle = graph(vec![
            write_node("left", &["right"], "previous_success"),
            write_node("right", &["left"], "previous_success"),
        ]);
        assert!(parse_edg(&cycle).is_none());
    }
}
