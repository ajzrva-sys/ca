//! Keyword stop rules and stand-ins for the outbound request copy.
//!
//! Matching uses NFKC, case folding, and ignored zero-width characters.
//! Literal phrases also require word boundaries. A trip names the rule id
//! and never the matched text.

use crate::provider_filter::{
    ProviderFilterConfig, ProviderFilterKind, ProviderFilterTarget, StopText,
};
use regex::Regex;
use std::sync::{OnceLock, RwLock};
use unicode_normalization::UnicodeNormalization;

#[cfg(test)]
const CARRY_BYTES: usize = 8 * 1024;

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone)]
struct LiteralRule {
    id: String,
    needle: String,
    target: ProviderFilterTarget,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone)]
struct RegexRule {
    id: String,
    pattern: Regex,
    target: ProviderFilterTarget,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone)]
struct UrlRule {
    id: String,
    scheme: String,
    host: String,
    port: u16,
    segments: Vec<String>,
    target: ProviderFilterTarget,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone)]
struct StandIn {
    from: String,
    to: String,
    url: bool,
}

#[derive(Clone)]
pub(crate) struct Engine {
    enabled: bool,
    literals: Vec<LiteralRule>,
    regexes: Vec<RegexRule>,
    urls: Vec<UrlRule>,
    stand_ins: Vec<StandIn>,
    trip_file: Option<std::path::PathBuf>,
}

struct State {
    engine: Engine,
    tripped: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    reason: Option<String>,
}

fn slot() -> &'static RwLock<State> {
    static SLOT: OnceLock<RwLock<State>> = OnceLock::new();
    SLOT.get_or_init(|| {
        RwLock::new(State {
            engine: Engine {
                enabled: false,
                literals: Vec::new(),
                regexes: Vec::new(),
                urls: Vec::new(),
                stand_ins: Vec::new(),
                trip_file: None,
            },
            tripped: false,
            reason: None,
        })
    })
}

fn read_state() -> std::sync::RwLockReadGuard<'static, State> {
    slot().read().unwrap_or_else(|poison| poison.into_inner())
}

fn write_state() -> std::sync::RwLockWriteGuard<'static, State> {
    slot().write().unwrap_or_else(|poison| poison.into_inner())
}

pub fn install(config: &ProviderFilterConfig) {
    crate::provider_filter::with_process_filter(|| {
        let engine = compile(config);
        let mut state = write_state();
        if state.tripped {
            return;
        }
        state.engine = engine;
    });
}

pub fn active() -> bool {
    let state = read_state();
    state.engine.enabled && watches_engine(&state.engine)
}

pub fn enabled_but_inert(config: &ProviderFilterConfig) -> bool {
    config.enabled && !watches_engine(&compile(config))
}

pub fn inert_warning(config: &ProviderFilterConfig) -> Option<String> {
    if !config.enabled {
        return None;
    }
    if enabled_but_inert(config) {
        return Some(
            "WARNING: [provider_filter] enabled = true, but no keyword stop, hide, or trip rule is armed. Requests are not filtered."
                .into(),
        );
    }
    if config.hide.filenames {
        return Some("WARNING: keyword filter is active. Filename aliases stay off.".into());
    }
    None
}

pub fn status_line() -> Option<String> {
    let filter = crate::provider_filter::current();
    let presentation = filter.presentation();
    match presentation.status {
        crate::provider_filter::FilterStatus::Off => None,
        crate::provider_filter::FilterStatus::Empty => {
            Some("keyword filter enabled but inert".into())
        }
        crate::provider_filter::FilterStatus::Active => Some("keyword filter on".into()),
        crate::provider_filter::FilterStatus::Stopped => {
            Some(format!("keyword filter stopped · {}", presentation.detail))
        }
    }
}

#[cfg(test)]
pub fn is_tripped() -> bool {
    read_state().tripped || poll_trip_file()
}

#[cfg(test)]
pub fn trip_reason() -> Option<String> {
    read_state().reason.clone()
}

pub(crate) fn compile_config(config: &ProviderFilterConfig) -> Engine {
    compile(config)
}

pub(crate) fn engine_watches(engine: &Engine) -> bool {
    watches_engine(engine)
}

pub(crate) fn literal_matches(bytes: &[u8], needle: &str) -> bool {
    let text = String::from_utf8_lossy(bytes);
    !find_keyword_spans(&text, needle).is_empty()
}

pub(crate) fn replace_literal(text: &str, from: &str, to: &str) -> String {
    replace_keyword(text, from, to)
}

pub(crate) fn fold_text(text: &str) -> String {
    fold(text)
}

pub(crate) fn engine_rewrites(engine: &Engine) -> bool {
    engine.enabled && !engine.stand_ins.is_empty()
}

#[cfg(test)]
pub(crate) fn rewrite_with_engine(engine: &Engine, text: &str) -> String {
    if !engine.enabled {
        return text.to_string();
    }
    rewrite_with(engine, text)
}

#[cfg(test)]
pub(crate) fn restore_with_engine(engine: &Engine, text: &str) -> String {
    if !engine.enabled || engine.stand_ins.is_empty() {
        return text.to_string();
    }
    let mut output = text.to_string();
    let mut pairs = engine.stand_ins.clone();
    pairs.sort_by_key(|pair| std::cmp::Reverse(pair.to.len()));
    for pair in pairs {
        if pair.to.is_empty() {
            continue;
        }
        output = output.replace(&pair.to, &pair.from);
    }
    output
}

#[cfg(test)]
pub fn rewrite_text(text: &str) -> String {
    rewrite_with_engine(&read_state().engine, text)
}

#[cfg(test)]
pub fn restore_text(text: &str) -> String {
    restore_with_engine(&read_state().engine, text)
}

#[cfg(test)]
pub fn scan_response_chunk(carry: &mut Vec<u8>, chunk: &[u8]) -> Result<(), String> {
    if !active() && !is_tripped() {
        return Ok(());
    }
    if is_tripped() {
        return Err(stopped_detail());
    }
    carry.extend_from_slice(chunk);
    let result = scan_direction(carry, Direction::Response);
    if carry.len() > CARRY_BYTES {
        let start = carry.len() - CARRY_BYTES;
        carry.drain(..start);
    }
    if chunk.is_empty() {
        carry.clear();
    }
    result
}

#[cfg(test)]
pub fn scan_request_text(text: &str) -> Result<(), String> {
    scan_direction(text.as_bytes(), Direction::Request)
}

#[cfg(test)]
fn scan_direction(bytes: &[u8], direction: Direction) -> Result<(), String> {
    if is_tripped() {
        return Err(stopped_detail());
    }
    let state = read_state();
    if !state.engine.enabled {
        return Ok(());
    }
    let text = String::from_utf8_lossy(bytes);
    if let Some(id) = match_engine(&state.engine, &text, direction, true) {
        drop(state);
        trip(&id);
        return Err(stopped_detail());
    }
    Ok(())
}

fn compile(config: &ProviderFilterConfig) -> Engine {
    let mut engine = Engine {
        enabled: config.enabled,
        literals: Vec::new(),
        regexes: Vec::new(),
        urls: Vec::new(),
        stand_ins: Vec::new(),
        trip_file: config.trip_file.clone(),
    };
    if !config.enabled {
        return engine;
    }
    let phrases = phrase_list(config);
    let urls = url_list(config);
    let rules = if config.stop.rules.is_empty() {
        config.rules.clone()
    } else {
        config.stop.rules.clone()
    };
    for rule in rules {
        match rule.kind {
            ProviderFilterKind::Literal => engine.literals.push(LiteralRule {
                id: rule.id,
                needle: rule.pattern,
                target: rule.target,
            }),
            ProviderFilterKind::Regex => {
                if let Ok(pattern) = Regex::new(&format!("(?i){}", rule.pattern)) {
                    engine.regexes.push(RegexRule {
                        id: rule.id,
                        pattern,
                        target: rule.target,
                    });
                }
            }
        }
    }
    for (index, phrase) in phrases.iter().enumerate() {
        engine.literals.push(LiteralRule {
            id: format!("phrase-{}", index + 1),
            needle: phrase.0.clone(),
            target: ProviderFilterTarget::Both,
        });
        if phrase.1 {
            engine.stand_ins.push(StandIn {
                from: phrase.0.clone(),
                to: format!("ca-kw-{:02}", index + 1),
                url: false,
            });
        }
    }
    for (index, url) in urls.iter().enumerate() {
        if let Some(parsed) = parse_url(&url.0) {
            engine.urls.push(UrlRule {
                id: format!("url-{}", index + 1),
                scheme: parsed.0,
                host: parsed.1,
                port: parsed.2,
                segments: parsed.3,
                target: ProviderFilterTarget::Both,
            });
        }
        if url.1 {
            let scheme = parse_url(&url.0)
                .map(|item| item.0)
                .unwrap_or_else(|| "https".into());
            engine.stand_ins.push(StandIn {
                from: url.0.clone(),
                to: format!("{scheme}://ca-r{:02}.invalid", index + 1),
                url: true,
            });
        }
    }
    let pairs = if config.hide.pairs.is_empty() {
        config.adjustments.clone()
    } else {
        config.hide.pairs.clone()
    };
    for pair in pairs {
        engine.stand_ins.push(StandIn {
            url: parse_url(&pair.from).is_some(),
            from: pair.from,
            to: pair.to,
        });
    }
    for url in &config.hide.urls {
        engine.stand_ins.push(StandIn {
            from: url.from.clone(),
            to: url.to.clone(),
            url: true,
        });
    }
    let words = if config.hide.words.is_empty() {
        config.obfuscation_patterns.clone()
    } else {
        config.hide.words.clone()
    };
    let mut next = 1u32;
    for word in words {
        if engine
            .stand_ins
            .iter()
            .any(|item| fold(&item.from) == fold(&word))
        {
            continue;
        }
        let to = loop {
            let candidate = format!("ca-kw-{next:02}");
            next = next.saturating_add(1);
            if !engine.stand_ins.iter().any(|item| item.to == candidate) {
                break candidate;
            }
        };
        engine.stand_ins.push(StandIn {
            from: word,
            to,
            url: false,
        });
    }
    engine
}

fn phrase_list(config: &ProviderFilterConfig) -> Vec<(String, bool)> {
    if config.stop.phrases.is_empty() {
        config
            .phrases
            .iter()
            .map(|phrase| (phrase.clone(), config.obfuscate))
            .collect()
    } else {
        config
            .stop
            .phrases
            .iter()
            .map(|phrase| (stop_text(phrase), stop_mask(phrase)))
            .collect()
    }
}

fn url_list(config: &ProviderFilterConfig) -> Vec<(String, bool)> {
    if config.stop.urls.is_empty() {
        config
            .urls
            .iter()
            .map(|url| (url.clone(), config.obfuscate))
            .collect()
    } else {
        config
            .stop
            .urls
            .iter()
            .map(|url| (stop_text(url), stop_mask(url)))
            .collect()
    }
}

fn stop_text(value: &StopText) -> String {
    match value {
        StopText::Plain(text) => text.clone(),
        StopText::Detailed(detail) => detail.text.clone(),
    }
}

fn stop_mask(value: &StopText) -> bool {
    match value {
        StopText::Plain(_) => false,
        StopText::Detailed(detail) => detail.mask,
    }
}

fn watches_engine(engine: &Engine) -> bool {
    engine.enabled
        && (!engine.literals.is_empty()
            || !engine.regexes.is_empty()
            || !engine.urls.is_empty()
            || !engine.stand_ins.is_empty()
            || engine.trip_file.is_some())
}

#[cfg(test)]
fn rewrite_with(engine: &Engine, text: &str) -> String {
    let mut output = text.to_string();
    let mut stand_ins = engine.stand_ins.clone();
    stand_ins.sort_by_key(|item| std::cmp::Reverse(item.from.len()));
    for stand_in in stand_ins {
        if stand_in.url {
            output = replace_url(&output, &stand_in.from, &stand_in.to);
        } else {
            output = replace_keyword(&output, &stand_in.from, &stand_in.to);
        }
    }
    output
}

fn replace_keyword(text: &str, from: &str, to: &str) -> String {
    let spans = find_keyword_spans(text, from);
    if spans.is_empty() {
        return text.to_string();
    }
    let mut output = String::new();
    let mut cursor = 0;
    for (start, end) in spans {
        if start < cursor {
            continue;
        }
        output.push_str(&text[cursor..start]);
        output.push_str(to);
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    output
}

#[cfg(test)]
fn replace_url(text: &str, from: &str, to: &str) -> String {
    let Some(rule) = parse_url(from) else {
        return text.to_string();
    };
    let mut output = String::new();
    let mut cursor = 0;
    for found in url_spans(text, true) {
        if found.0 < cursor {
            continue;
        }
        if url_matches(&rule, &found.2) {
            output.push_str(&text[cursor..found.0]);
            output.push_str(to);
            if let Some(suffix) = found.2.strip_prefix(from.trim_end_matches('/')) {
                if !suffix.is_empty() && suffix.starts_with('/') {
                    output.push_str(suffix);
                }
            }
            cursor = found.1;
        }
    }
    output.push_str(&text[cursor..]);
    output
}

#[cfg(test)]
fn match_engine(engine: &Engine, text: &str, direction: Direction, eof: bool) -> Option<String> {
    let scanned = if matches!(direction, Direction::Request) {
        rewrite_with(engine, text)
    } else {
        text.to_string()
    };
    for rule in &engine.literals {
        if covers(rule.target, direction) && !find_keyword_spans(&scanned, &rule.needle).is_empty()
        {
            return Some(rule.id.clone());
        }
    }
    let folded = fold(&scanned);
    for rule in &engine.regexes {
        if covers(rule.target, direction) && rule.pattern.is_match(&folded) {
            return Some(rule.id.clone());
        }
    }
    for rule in &engine.urls {
        if !covers(rule.target, direction) {
            continue;
        }
        for (_, _, candidate) in url_spans(&scanned, eof) {
            if url_matches(
                &(
                    rule.scheme.clone(),
                    rule.host.clone(),
                    rule.port,
                    rule.segments.clone(),
                ),
                &candidate,
            ) {
                return Some(rule.id.clone());
            }
        }
    }
    None
}

#[cfg(test)]
fn covers(target: ProviderFilterTarget, direction: Direction) -> bool {
    matches!(
        (target, direction),
        (ProviderFilterTarget::Both, _)
            | (ProviderFilterTarget::Request, Direction::Request)
            | (ProviderFilterTarget::Response, Direction::Response)
    )
}

#[cfg(test)]
#[derive(Clone, Copy)]
enum Direction {
    Request,
    Response,
}

fn find_keyword_spans(text: &str, needle: &str) -> Vec<(usize, usize)> {
    let needle_fold = fold(needle);
    if needle_fold.is_empty() {
        return Vec::new();
    }
    if text.is_ascii() && needle.is_ascii() {
        let folded = text.to_ascii_lowercase();
        let mut spans = Vec::new();
        let mut search = 0;
        while let Some(offset) = folded[search..].find(&needle_fold) {
            let start = search + offset;
            let end = start + needle_fold.len();
            if boundary_ok(&folded, start, end, &needle_fold) {
                spans.push((start, end));
            }
            search = start + 1;
            if search >= folded.len() {
                break;
            }
        }
        return spans;
    }
    let (folded, map) = fold_with_map(text);
    let mut spans = Vec::new();
    let mut search = 0;
    while let Some(offset) = folded[search..].find(&needle_fold) {
        let start = search + offset;
        let end = start + needle_fold.len();
        if boundary_ok(&folded, start, end, &needle_fold) {
            if let (Some(orig_start), Some(orig_end)) =
                (map.get(start), map.get(end.saturating_sub(1)))
            {
                spans.push((orig_start.0, orig_end.1));
            }
        }
        search = start + 1;
        if search >= folded.len() {
            break;
        }
    }
    spans
}

fn boundary_ok(folded: &str, start: usize, end: usize, needle: &str) -> bool {
    let left_needed = needle.chars().next().is_some_and(is_word_char);
    let right_needed = needle.chars().next_back().is_some_and(is_word_char);
    if left_needed {
        if let Some(prev) = folded[..start].chars().next_back() {
            if is_word_char(prev) {
                return false;
            }
        }
    }
    if right_needed {
        if let Some(next) = folded[end..].chars().next() {
            if is_word_char(next) {
                return false;
            }
        }
    }
    true
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn fold(text: &str) -> String {
    fold_with_map(text).0
}

fn fold_with_map(text: &str) -> (String, Vec<(usize, usize)>) {
    if text.is_ascii() {
        let folded = text.to_ascii_lowercase();
        let map = (0..folded.len()).map(|index| (index, index + 1)).collect();
        return (folded, map);
    }
    let mut folded = String::new();
    let mut map = Vec::new();
    for (index, ch) in text.char_indices() {
        if is_ignorable(ch) {
            continue;
        }
        let end = index + ch.len_utf8();
        let piece: String = ch.nfkc().collect::<String>().to_lowercase();
        for folded_ch in piece.chars() {
            if folded_ch == 'ß' || folded_ch == 'ẞ' {
                let before = folded.len();
                folded.push_str("ss");
                for _ in before..folded.len() {
                    map.push((index, end));
                }
                continue;
            }
            let out = folded_ch;
            if is_ignorable(out) {
                continue;
            }
            let before = folded.len();
            folded.push(out);
            for _ in before..folded.len() {
                map.push((index, end));
            }
        }
    }
    (folded, map)
}

fn is_ignorable(ch: char) -> bool {
    matches!(
        ch,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200c}'
            | '\u{200d}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'
            | '\u{202b}'
            | '\u{202c}'
            | '\u{202d}'
            | '\u{202e}'
            | '\u{2060}'
            | '\u{2061}'
            | '\u{2062}'
            | '\u{2063}'
            | '\u{2064}'
            | '\u{2066}'
            | '\u{2067}'
            | '\u{2068}'
            | '\u{2069}'
            | '\u{feff}'
    )
}

fn parse_url(raw: &str) -> Option<(String, String, u16, Vec<String>)> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    let host = fold(parsed.host_str()?);
    let port = parsed.port_or_known_default()?;
    Some((
        parsed.scheme().to_string(),
        host,
        port,
        path_segments(parsed.path()),
    ))
}

fn path_segments(path: &str) -> Vec<String> {
    if path.is_empty() || path == "/" {
        return Vec::new();
    }
    let path = path.strip_prefix('/').unwrap_or(path);
    let path = path.strip_suffix('/').unwrap_or(path);
    path.split('/').map(fold).collect()
}

#[cfg(test)]
fn url_spans(text: &str, eof: bool) -> Vec<(usize, usize, String)> {
    static RULE: OnceLock<Regex> = OnceLock::new();
    let regex =
        RULE.get_or_init(|| Regex::new(r#"(?i)https?://[^\s<>"'\\]+"#).expect("url finder"));
    regex
        .find_iter(text)
        .filter(|found| {
            let raw = found.as_str();
            eof || found.end() < text.len() || raw.contains('?') || raw.contains('#')
        })
        .map(|found| {
            let raw = found.as_str().trim_end_matches(['.', ',', ';', ')', ']']);
            (found.start(), found.start() + raw.len(), raw.to_string())
        })
        .collect()
}

#[cfg(test)]
fn url_matches(rule: &(String, String, u16, Vec<String>), candidate: &str) -> bool {
    let Some(parsed) = parse_url(candidate) else {
        return false;
    };
    if parsed.0 != rule.0 || parsed.1 != rule.1 || parsed.2 != rule.2 {
        return false;
    }
    if rule.3.is_empty() {
        return parsed.3.is_empty();
    }
    parsed.3 == rule.3
}

#[cfg(test)]
fn trip(rule: &str) {
    let mut state = write_state();
    state.tripped = true;
    if state.reason.is_none() {
        state.reason = Some(rule.to_string());
    }
}

#[cfg(test)]
fn stopped_detail() -> String {
    let reason = trip_reason().unwrap_or_else(|| "rule".into());
    format!("keyword filter stopped the request ({reason})")
}

#[cfg(test)]
fn poll_trip_file() -> bool {
    let path = {
        let state = read_state();
        if !state.engine.enabled {
            return false;
        }
        state.engine.trip_file.clone()
    };
    let Some(path) = path else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    if text.trim() == "stop" {
        trip("trip-file");
        true
    } else {
        false
    }
}

#[cfg(test)]
pub fn reset_for_test(config: &ProviderFilterConfig) {
    crate::provider_filter::with_process_filter(|| {
        let mut state = write_state();
        state.tripped = false;
        state.reason = None;
        state.engine = compile(config);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with_phrase(phrase: &str) -> ProviderFilterConfig {
        ProviderFilterConfig {
            enabled: true,
            phrases: vec![phrase.into()],
            ..ProviderFilterConfig::default()
        }
    }

    fn with_filter(config: &ProviderFilterConfig, body: impl FnOnce()) {
        crate::provider_filter::with_test_filter(config, || {
            reset_for_test(config);
            body();
        });
    }

    #[test]
    fn stop_phrase_blocks_and_names_the_rule_id() {
        with_filter(&config_with_phrase("stop-phrase-sample"), || {
            let error = scan_request_text("please stop-phrase-sample now").unwrap_err();
            assert!(error.contains("phrase-1"), "{error}");
            assert!(!error.contains("stop-phrase-sample"), "{error}");
        });
    }

    #[test]
    fn url_rule_ignores_lookalike_hosts() {
        let config = ProviderFilterConfig {
            enabled: true,
            urls: vec!["http://stop.com".into()],
            ..ProviderFilterConfig::default()
        };
        with_filter(&config, || {
            assert!(scan_request_text("see http://stop.com.evil/path").is_ok());
            assert!(scan_request_text("see http://notstop.com").is_ok());
            let error = scan_request_text("see http://stop.com/").unwrap_err();
            assert!(error.contains("url-1"), "{error}");
            assert!(!error.contains("stop.com"), "{error}");
        });
    }

    #[test]
    fn obfuscation_round_trip_and_unicode_evasion() {
        let config = ProviderFilterConfig {
            enabled: true,
            obfuscate: true,
            phrases: vec!["secret".into()],
            ..ProviderFilterConfig::default()
        };
        with_filter(&config, || {
            let rewritten = rewrite_text("keep SECRET and ｓｅｃｒｅｔ and se\u{200d}cret");
            assert!(!fold(&rewritten).contains("secret"), "{rewritten}");
            assert!(rewritten.contains("ca-kw-01"), "{rewritten}");
            let restored = restore_text(&rewritten.replace("ca-kw-01", "ca-kw-01"));
            assert!(fold(&restored).contains("secret"), "{restored}");
            assert!(scan_request_text(&rewritten).is_ok());
        });
    }

    #[test]
    fn response_trip_stops_on_a_split_phrase() {
        with_filter(&config_with_phrase("halt-now"), || {
            let mut carry = Vec::new();
            scan_response_chunk(&mut carry, b"please halt-").unwrap();
            let error = scan_response_chunk(&mut carry, b"now please").unwrap_err();
            assert!(error.contains("phrase-1"), "{error}");
        });
    }

    #[test]
    fn word_boundary_leaves_embedded_letters() {
        with_filter(&config_with_phrase("cat"), || {
            assert!(scan_request_text("category").is_ok());
            assert!(scan_request_text("a cat!").is_err());
        });
    }
}
