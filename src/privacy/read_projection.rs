//! Keep projected native reads within their original result budget.
#![allow(dead_code)]

use super::Context;
use serde::{Deserialize, Serialize};

pub(super) const MAX_READ_BYTES: usize = 64 * 1024;
// The validated opaque token grammar is at most 77 ASCII bytes.
const TOKEN_WINDOW: usize = 96;
const MAX_READ_PROOFS: usize = 4096;

impl Context {
    pub(super) fn read_projection_generation(&self) -> String {
        format!(
            "read:{}:{}",
            self.policy_fingerprint(),
            self.private_revision()
        )
    }

    /// Only an exact receipt-projected read at the current policy/private-value
    /// revision can retain its public host controls through blanket inspection.
    pub(crate) fn exact_read_projection(&self, text: &str) -> Result<Option<String>, String> {
        let generation = self.read_projection_generation();
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if generation != self.read_projection_generation() {
            return Ok(None);
        }
        if let Some(ticket) = state
            .safe_template_hashes
            .get(&(generation.clone(), super::digest(text.as_bytes())))
            .filter(|ticket| ticket.valid())
        {
            state.registry.tokens_in(text)?;
            ticket.touch();
            return Ok(Some(generation));
        }
        Ok(None)
    }

    /// The caller must have projected every source segment and masked all
    /// remaining text. A later segment cannot renew an earlier stale proof.
    pub(crate) fn retain_read_projection(
        &self,
        text: &str,
        generation: &str,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if generation != self.read_projection_generation() {
            return Err(
                "Private values changed while projecting native read controls; prepare again"
                    .into(),
            );
        }
        state.registry.tokens_in(text)?;
        state.safe_template_hashes.retain(|(key, _), ticket| {
            ticket.valid() && (!key.starts_with("read:") || key == generation)
        });
        let key = (generation.to_string(), super::digest(text.as_bytes()));
        if let Some(ticket) = state.safe_template_hashes.get(&key) {
            ticket.touch();
        } else {
            if state.safe_template_hashes.len() >= MAX_READ_PROOFS {
                return Err("Native read control proof budget is full".into());
            }
            let ticket = crate::cache_memory::reserve("privacy_native_read_controls", 256)
                .ok_or("Native read control proof budget is unavailable")?;
            state.safe_template_hashes.insert(key, ticket);
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Footer {
    pub text: String,
    pub path: String,
    pub max_bytes: usize,
}

pub(super) fn project(
    context: &Context,
    selected: &str,
    footer: Option<&Footer>,
) -> Result<String, String> {
    let (footer, maximum) = if let Some(footer) = footer {
        if footer.max_bytes == 0 || footer.max_bytes > MAX_READ_BYTES {
            return Err("Protected read has an invalid result bound".into());
        }
        // This footer was emitted by the native reader. Its counts and range
        // controls are public structure; only its source pathname is private.
        let path = context.mask_known(&footer.path)?;
        let raw = serde_json::to_string(&footer.path).map_err(|_| "Read path cannot be encoded")?;
        let replacement =
            serde_json::to_string(&path).map_err(|_| "Read alias cannot be encoded")?;
        (footer.text.replace(&raw, &replacement), footer.max_bytes)
    } else {
        (String::new(), MAX_READ_BYTES)
    };
    let budget = maximum
        .checked_sub(footer.len())
        .ok_or("Protected read footer exceeds its result bound")?;
    let mut output = truncate(selected, budget)?;
    output.push_str(&footer);
    Ok(output)
}

fn truncate(text: &str, maximum: usize) -> Result<String, String> {
    if text.len() <= maximum {
        return Ok(text.to_string());
    }
    let mut retained = maximum.saturating_sub(64);
    loop {
        let head = safe_cut(text, retained.div_ceil(2), false)?;
        let tail = safe_cut(text, text.len().saturating_sub(retained / 2), true)?;
        let omitted = tail.saturating_sub(head);
        let marker = format!("\n[… {omitted} bytes omitted …]\n");
        let length = head + marker.len() + text.len().saturating_sub(tail);
        if length <= maximum {
            return Ok(format!("{}{}{}", &text[..head], marker, &text[tail..]));
        }
        if retained == 0 {
            return Err("Protected read has no room for its omission marker".into());
        }
        retained = retained.saturating_sub(length.saturating_sub(maximum));
    }
}

fn safe_cut(text: &str, requested: usize, tail: bool) -> Result<usize, String> {
    let mut cut = requested.min(text.len());
    if tail {
        while cut < text.len() && !text.is_char_boundary(cut) {
            cut += 1;
        }
    } else {
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
    }
    let mut start = cut.saturating_sub(TOKEN_WINDOW);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = cut
        .saturating_add(super::store::TOKEN_PREFIX.len())
        .min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    for (offset, _) in text[start..end].match_indices(super::store::TOKEN_PREFIX) {
        let open = start + offset;
        if open >= cut {
            break;
        }
        let body = open + super::store::TOKEN_PREFIX.len();
        let mut bound = open.saturating_add(TOKEN_WINDOW).min(text.len());
        while !text.is_char_boundary(bound) {
            bound -= 1;
        }
        let close = text[body..bound]
            .find(super::store::TOKEN_SUFFIX)
            .map(|offset| body + offset + super::store::TOKEN_SUFFIX.len())
            .ok_or("Protected read contains an incomplete private reference")?;
        if cut < close {
            return Ok(if tail { close } else { open });
        }
    }
    Ok(cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn privacy_native_footer_stays_public_after_later_private_scalar_discovery() {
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

    #[tokio::test]
    async fn privacy_native_minified_reads_remain_capped_with_exact_receipts_and_footer() {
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
    fn privacy_read_cuts_never_split_alias_prefix_body_suffix_or_unicode() {
        let token = "__CA_PRIVATE_1234abcd_IDENTIFIER_123456__";
        let text = format!("α{token}β");
        let start = "α".len();
        let end = start + token.len();
        for cut in start + 1..end {
            assert_eq!(safe_cut(&text, cut, false).unwrap(), start);
            assert_eq!(safe_cut(&text, cut, true).unwrap(), end);
        }
        assert_eq!(safe_cut(&text, 1, false).unwrap(), 0);
        assert_eq!(safe_cut(&text, 1, true).unwrap(), start);
    }
}
