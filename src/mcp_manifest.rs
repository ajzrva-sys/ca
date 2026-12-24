use crate::config::McpManifestPin;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestTool {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CanonicalManifest {
    tools: Vec<ManifestTool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestDrift {
    pub server: String,
    pub pinned_sha256: String,
    pub live_sha256: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
}

impl ManifestDrift {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.added.is_empty() {
            parts.push(format!("added {}", self.added.join(", ")));
        }
        if !self.removed.is_empty() {
            parts.push(format!("removed {}", self.removed.join(", ")));
        }
        if !self.modified.is_empty() {
            parts.push(format!("modified {}", self.modified.join(", ")));
        }
        if parts.is_empty() {
            parts.push("canonical manifest hash changed".into());
        }
        format!(
            "MCP server {} tool manifest drifted ({}; pinned {}; live {}). Re-approve with /mcp trust-manifest {} {}",
            self.server,
            parts.join("; "),
            self.pinned_sha256,
            self.live_sha256,
            self.server,
            self.live_sha256
        )
    }
}

pub fn advertised_tools_from_remote(
    tools: &[(String, String, serde_json::Value)],
) -> Result<Vec<ManifestTool>, String> {
    let mut advertised = tools
        .iter()
        .map(|(name, description, schema)| ManifestTool {
            name: name.clone(),
            description: description.clone(),
            input_schema: crate::json_compat::sorted_value(schema),
        })
        .collect::<Vec<_>>();
    advertised.sort_by(|left, right| left.name.cmp(&right.name));
    for pair in advertised.windows(2) {
        if pair[0].name == pair[1].name {
            return Err(format!("duplicate advertised tool name {:?}", pair[0].name));
        }
    }
    Ok(advertised)
}

pub fn canonical_manifest_json(tools: &[ManifestTool]) -> Result<String, String> {
    let mut canonical = tools.to_vec();
    canonical.sort_by(|left, right| left.name.cmp(&right.name));
    for tool in &mut canonical {
        tool.input_schema = crate::json_compat::sorted_value(&tool.input_schema);
    }
    let value = serde_json::to_value(CanonicalManifest { tools: canonical })
        .map_err(|error| error.to_string())?;
    crate::json_compat::to_string(&value).map_err(|error| error.to_string())
}

pub fn manifest_sha256(tools: &[ManifestTool]) -> Result<String, String> {
    let json = canonical_manifest_json(tools)?;
    Ok(hex_digest(json.as_bytes()))
}

pub fn pin_from_tools(
    server: &str,
    origin: &str,
    workspace: Option<PathBuf>,
    tools: &[ManifestTool],
) -> Result<McpManifestPin, String> {
    let manifest = canonical_manifest_json(tools)?;
    Ok(McpManifestPin {
        server: server.to_string(),
        origin: origin.to_string(),
        workspace,
        sha256: hex_digest(manifest.as_bytes()),
        manifest,
    })
}

pub fn parse_pin_tools(pin: &McpManifestPin) -> Result<Vec<ManifestTool>, String> {
    let parsed: CanonicalManifest =
        serde_json::from_str(&pin.manifest).map_err(|error| error.to_string())?;
    advertised_tools_from_remote(
        &parsed
            .tools
            .into_iter()
            .map(|tool| (tool.name, tool.description, tool.input_schema))
            .collect::<Vec<_>>(),
    )
}

pub fn diff_manifests(
    server: &str,
    pinned: &[ManifestTool],
    live: &[ManifestTool],
    pinned_sha256: &str,
    live_sha256: &str,
) -> ManifestDrift {
    let pinned_names = pinned
        .iter()
        .map(|tool| (tool.name.as_str(), tool))
        .collect::<std::collections::BTreeMap<_, _>>();
    let live_names = live
        .iter()
        .map(|tool| (tool.name.as_str(), tool))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();
    for (name, tool) in &live_names {
        match pinned_names.get(name) {
            None => added.push((*name).to_string()),
            Some(previous)
                if previous.description != tool.description
                    || previous.input_schema != tool.input_schema =>
            {
                modified.push((*name).to_string());
            }
            Some(_) => {}
        }
    }
    for name in pinned_names.keys() {
        if !live_names.contains_key(name) {
            removed.push((*name).to_string());
        }
    }
    ManifestDrift {
        server: server.to_string(),
        pinned_sha256: pinned_sha256.to_string(),
        live_sha256: live_sha256.to_string(),
        added,
        removed,
        modified,
    }
}

pub fn matching_pin<'a>(
    pins: &'a [McpManifestPin],
    server: &str,
    origin: &str,
    workspace: Option<&Path>,
) -> Option<&'a McpManifestPin> {
    pins.iter().find(|pin| {
        pin.server == server && pin.origin == origin && pin.workspace.as_deref() == workspace
    })
}

pub fn replace_pin(pins: &mut Vec<McpManifestPin>, pin: McpManifestPin) {
    pins.retain(|current| {
        !(current.server == pin.server
            && current.origin == pin.origin
            && current.workspace == pin.workspace)
    });
    pins.push(pin);
    pins.sort_by(|left, right| {
        left.origin
            .cmp(&right.origin)
            .then_with(|| left.server.cmp(&right.server))
            .then_with(|| left.workspace.cmp(&right.workspace))
    });
}

fn hex_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, description: &str, schema: serde_json::Value) -> ManifestTool {
        ManifestTool {
            name: name.into(),
            description: description.into(),
            input_schema: schema,
        }
    }

    #[test]
    fn canonical_manifest_hash_ignores_tool_and_key_order() {
        let first = advertised_tools_from_remote(&[
            (
                "zebra".into(),
                "Z".into(),
                serde_json::json!({"type":"object","properties":{"b":{"type":"string"},"a":{"type":"integer"}}}),
            ),
            (
                "apple".into(),
                "A".into(),
                serde_json::json!({"required":["text"],"type":"object"}),
            ),
        ])
        .unwrap();
        let second = advertised_tools_from_remote(&[
            (
                "apple".into(),
                "A".into(),
                serde_json::json!({"type":"object","required":["text"]}),
            ),
            (
                "zebra".into(),
                "Z".into(),
                serde_json::json!({"properties":{"a":{"type":"integer"},"b":{"type":"string"}},"type":"object"}),
            ),
        ])
        .unwrap();
        assert_eq!(
            manifest_sha256(&first).unwrap(),
            manifest_sha256(&second).unwrap()
        );
        assert_eq!(
            canonical_manifest_json(&first).unwrap(),
            canonical_manifest_json(&second).unwrap()
        );
    }

    #[test]
    fn canonical_manifest_hash_changes_when_description_or_schema_changes() {
        let baseline = vec![tool(
            "echo",
            "Echo input",
            serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}}),
        )];
        let description = vec![tool(
            "echo",
            "Echo changed",
            serde_json::json!({"type":"object","properties":{"text":{"type":"string"}}}),
        )];
        let schema = vec![tool(
            "echo",
            "Echo input",
            serde_json::json!({"type":"object","properties":{"text":{"type":"number"}}}),
        )];
        let baseline_hash = manifest_sha256(&baseline).unwrap();
        assert_ne!(baseline_hash, manifest_sha256(&description).unwrap());
        assert_ne!(baseline_hash, manifest_sha256(&schema).unwrap());
    }

    #[test]
    fn manifest_diff_reports_added_removed_and_modified_tools() {
        let pinned = vec![
            tool("echo", "Echo", serde_json::json!({"type":"object"})),
            tool("keep", "Keep", serde_json::json!({"type":"object"})),
            tool("gone", "Gone", serde_json::json!({"type":"object"})),
        ];
        let live = vec![
            tool("echo", "Echo changed", serde_json::json!({"type":"object"})),
            tool("keep", "Keep", serde_json::json!({"type":"object"})),
            tool("fresh", "Fresh", serde_json::json!({"type":"object"})),
        ];
        let drift = diff_manifests("fake", &pinned, &live, "old", "new");
        assert_eq!(drift.added, ["fresh"]);
        assert_eq!(drift.removed, ["gone"]);
        assert_eq!(drift.modified, ["echo"]);
        let summary = drift.summary();
        assert!(summary.contains("added fresh"), "{summary}");
        assert!(summary.contains("removed gone"), "{summary}");
        assert!(summary.contains("modified echo"), "{summary}");
        assert!(
            summary.contains("/mcp trust-manifest fake new"),
            "{summary}"
        );
    }
}
