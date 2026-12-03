use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::provider::ProviderProtocol;

fn openai_cache_usage(usage: &Value) -> (Option<i64>, Option<i64>, i64) {
    let cache_read_tokens = usage
        .get("cache_read_input_tokens")
        .or_else(|| usage.get("cache_read_tokens"))
        .or_else(|| usage.get("cached_tokens"))
        .or_else(|| {
            usage
                .get("prompt_tokens_details")
                .and_then(|details| details.get("cached_tokens"))
        })
        .or_else(|| {
            usage
                .get("input_tokens_details")
                .and_then(|details| details.get("cached_tokens"))
        })
        .and_then(Value::as_i64);
    // New OpenAI usage reports the write total under the input/prompt token
    // details, optionally split by TTL. Mirror `stream.rs`: the reported total
    // is canonical and the TTL split is only a fallback, never added on top of
    // it, so the same raw usage yields the same cache-write count on the
    // streaming and non-streaming paths.
    let input_details = usage
        .get("input_tokens_details")
        .or_else(|| usage.get("prompt_tokens_details"));
    let cache_write_details =
        input_details.and_then(|details| details.get("cache_write_tokens_details"));
    let cache_write_30m_tokens = cache_write_details
        .and_then(|details| details.get("ttl_30m_tokens"))
        .and_then(Value::as_i64);
    let cache_write_12h_tokens = cache_write_details
        .and_then(|details| details.get("ttl_12h_tokens"))
        .and_then(Value::as_i64);
    let cache_write_total = input_details
        .and_then(|details| details.get("cache_write_tokens"))
        .or_else(|| usage.get("cache_write_tokens"))
        .and_then(Value::as_i64)
        .or_else(|| match (cache_write_30m_tokens, cache_write_12h_tokens) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
        });
    let cache_creation_tokens = usage
        .get("cache_creation_input_tokens")
        .or_else(|| usage.get("cache_creation_tokens"))
        .and_then(Value::as_i64)
        .or(cache_write_total);
    let cached_tokens = cache_read_tokens.unwrap_or(0);
    (cache_read_tokens, cache_creation_tokens, cached_tokens)
}

fn json_string_or(value: Option<&Value>, fallback: &str) -> Value {
    // `unwrap_or` on a cloned `Value::Null` keeps the null; tool_call ids are
    // frequently present-but-null on the wire, which Anthropic clients reject.
    value
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(|value| Value::String(value.to_string()))
        .unwrap_or_else(|| Value::String(fallback.to_string()))
}

fn anthropic_cache_usage(usage: &Value) -> (i64, i64, i64, i64) {
    let input_tokens = usage
        .get("input_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let cache_read_tokens = usage
        .get("cache_read_input_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let cache_creation_tokens = usage
        .get("cache_creation_input_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let total_input_tokens = input_tokens + cache_read_tokens + cache_creation_tokens;
    (
        input_tokens,
        cache_read_tokens,
        cache_creation_tokens,
        total_input_tokens,
    )
}

fn anthropic_input_tokens_from_openai_usage(usage: &Value) -> i64 {
    let total_input_tokens = usage
        .get("input_tokens")
        .or_else(|| usage.get("prompt_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let (cache_read_tokens, cache_creation_tokens, _) = openai_cache_usage(usage);
    total_input_tokens
        .saturating_sub(cache_read_tokens.unwrap_or(0))
        .saturating_sub(cache_creation_tokens.unwrap_or(0))
}

fn extract_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(extract_text)
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => {
            if let Some(text) = map.get("refusal").and_then(Value::as_str) {
                return text.to_string();
            }
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                return text.to_string();
            }
            if let Some(text) = map.get("content").and_then(Value::as_str) {
                return text.to_string();
            }
            if let Some(text) = map.get("output_text").and_then(Value::as_str) {
                return text.to_string();
            }
            if let Some(text) = map.get("reasoning_content").and_then(Value::as_str) {
                return text.to_string();
            }
            if let Some(content) = map.get("content") {
                return extract_text(content);
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn parse_tool_input_object(input: &str) -> Value {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return json!({});
    }

    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Value::Object(map),
        _ => json!({ "_raw": input }),
    }
}

fn normalize_tool_input_object(value: Value) -> Value {
    match value {
        Value::Object(_) => value,
        Value::Null => json!({}),
        Value::String(text) => parse_tool_input_object(&text),
        other => json!({ "_raw": other }),
    }
}

fn stringify_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => serde_json::to_string(value).unwrap_or_default(),
    }
}

fn anthropic_message_content_blocks(message: &Value, role: &str) -> Vec<Value> {
    match message.get("content") {
        Some(Value::Array(blocks)) => blocks.clone(),
        Some(Value::String(text)) => {
            let block_type = if role == "assistant" {
                "output_text"
            } else {
                "text"
            };
            vec![json!({
                "type": block_type,
                "text": text
            })]
        }
        Some(content) => {
            let text = extract_text(content);
            if text.trim().is_empty() {
                Vec::new()
            } else {
                vec![json!({
                    "type": "text",
                    "text": text
                })]
            }
        }
        None => Vec::new(),
    }
}

/// Split an Anthropic `tool_result` payload into the text carried by the
/// upstream tool-output message and any non-text attachments.
///
/// OpenAI tool outputs (`tool` message content / `function_call_output.output`)
/// only carry a string, so images and documents must be re-emitted as content
/// parts on a following user message. Serializing a tool result that contains
/// only an image would ship the base64 payload as plain text — the upstream
/// tokenizes it as prompt tokens, and one screenshot can exceed the whole
/// context window. Mixed text+image results keep the text and the attachment.
fn anthropic_tool_result_parts(
    content: Option<&Value>,
    map_attachment: fn(&Value) -> Option<Value>,
) -> (String, Vec<Value>) {
    let Some(content) = content else {
        return (String::new(), Vec::new());
    };
    match content {
        Value::String(text) => (text.clone(), Vec::new()),
        Value::Array(items) => {
            let mut texts = Vec::new();
            let mut attachments = Vec::new();
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("image") | Some("document") => {
                        if let Some(part) = map_attachment(item) {
                            attachments.push(part);
                        } else if let Some(text) = attachment_fallback_text(item) {
                            // Unsupported source kind: keep a readable trace
                            // instead of dropping the block silently.
                            texts.push(text);
                        }
                    }
                    Some("text") | Some("input_text") | Some("output_text") => {
                        // Whitespace-only text blocks must not degrade into a
                        // JSON literal; they simply contribute nothing.
                        let text = extract_text(item);
                        if !text.trim().is_empty() {
                            texts.push(text);
                        }
                    }
                    _ => {
                        let text = extract_text(item);
                        if !text.trim().is_empty() {
                            texts.push(text);
                        } else if !item.is_null() {
                            // Unknown block types keep their payload instead
                            // of being dropped silently.
                            texts.push(stringify_value(item));
                        }
                    }
                }
            }
            (texts.join("\n"), attachments)
        }
        other => (stringify_value(other), Vec::new()),
    }
}

/// Readable fallback for an attachment block whose source kind the target
/// protocol cannot map (e.g. an Anthropic Files API `file` source, or a
/// `text` document). Text documents contribute their body; anything else
/// leaves a short marker so the loss is visible without re-introducing the
/// base64-as-text blowup.
fn attachment_fallback_text(block: &Value) -> Option<String> {
    let source = block.get("source");
    let source_type = source
        .and_then(|value| value.get("type"))
        .and_then(Value::as_str);
    let kind = block.get("type").and_then(Value::as_str)?;
    if source_type == Some("text") {
        // A text document normally carries its body in `source.data`; a
        // malformed one still leaves the marker so the block isn't dropped.
        return Some(
            source
                .and_then(|value| value.get("data"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("[{kind} attachment omitted: text]")),
        );
    }
    let media_type = source
        .and_then(|value| value.get("media_type"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    Some(format!("[{kind} attachment omitted: {media_type}]"))
}

/// Tool-output text for an attachment-only result: upstreams may reject an
/// empty tool content, and the model still gets the attachment in the
/// following user message.
const ATTACHMENT_ONLY_TOOL_TEXT: &str = "[attachment]";

fn anthropic_source_to_openai_image_url(source: &Value) -> Option<String> {
    match source.get("type").and_then(Value::as_str) {
        Some("url") => source
            .get("url")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        Some("base64") => {
            let media_type = source.get("media_type").and_then(Value::as_str)?;
            let data = source.get("data").and_then(Value::as_str)?;
            Some(format!("data:{media_type};base64,{data}"))
        }
        _ => None,
    }
}

fn anthropic_source_to_openai_file(source: &Value, filename: Option<&str>) -> Option<Value> {
    let mut file = Map::new();
    match source.get("type").and_then(Value::as_str) {
        Some("url") => {
            let url = source.get("url").and_then(Value::as_str)?;
            file.insert("file_url".to_string(), Value::String(url.to_string()));
        }
        Some("base64") => {
            let data = source.get("data").and_then(Value::as_str)?;
            file.insert("file_data".to_string(), Value::String(data.to_string()));
        }
        Some("file") => {
            let file_id = source.get("file_id").and_then(Value::as_str)?;
            file.insert("file_id".to_string(), Value::String(file_id.to_string()));
        }
        _ => return None,
    }
    if let Some(filename) = filename.filter(|value| !value.trim().is_empty()) {
        file.insert("filename".to_string(), Value::String(filename.to_string()));
    }
    Some(Value::Object(file))
}

fn anthropic_block_to_openai_chat_part(block: &Value) -> Option<Value> {
    match block.get("type").and_then(Value::as_str) {
        Some("text") | Some("input_text") | Some("output_text") => Some(json!({
            "type": "text",
            "text": extract_text(block)
        })),
        Some("image") => {
            let source = block.get("source")?;
            let url = anthropic_source_to_openai_image_url(source)?;
            Some(json!({
                "type": "image_url",
                "image_url": {
                    "url": url,
                    "detail": "auto"
                }
            }))
        }
        Some("document") => {
            let source = block.get("source")?;
            let file = anthropic_source_to_openai_file(
                source,
                block.get("title").and_then(Value::as_str),
            )?;
            Some(json!({
                "type": "file",
                "file": file
            }))
        }
        _ => None,
    }
}

fn anthropic_block_to_openai_response_content_part(block: &Value) -> Option<Value> {
    match block.get("type").and_then(Value::as_str) {
        Some("text") | Some("input_text") => Some(json!({
            "type": "input_text",
            "text": extract_text(block)
        })),
        Some("output_text") => Some(json!({
            "type": "output_text",
            "text": extract_text(block)
        })),
        Some("image") => {
            let source = block.get("source")?;
            let image_url = anthropic_source_to_openai_image_url(source)?;
            Some(json!({
                "type": "input_image",
                "image_url": image_url,
                "detail": "auto"
            }))
        }
        Some("document") => {
            let source = block.get("source")?;
            let file = anthropic_source_to_openai_file(
                source,
                block.get("title").and_then(Value::as_str),
            )?;
            let mut object = Map::new();
            object.insert("type".to_string(), Value::String("input_file".to_string()));
            if let Some(file_id) = file.get("file_id").and_then(Value::as_str) {
                object.insert("file_id".to_string(), Value::String(file_id.to_string()));
            }
            if let Some(file_url) = file.get("file_url").and_then(Value::as_str) {
                object.insert("file_url".to_string(), Value::String(file_url.to_string()));
            }
            if let Some(file_data) = file.get("file_data").and_then(Value::as_str) {
                object.insert(
                    "file_data".to_string(),
                    Value::String(file_data.to_string()),
                );
            }
            if let Some(filename) = file.get("filename").and_then(Value::as_str) {
                object.insert("filename".to_string(), Value::String(filename.to_string()));
            }
            Some(Value::Object(object))
        }
        _ => None,
    }
}

fn openai_image_url_to_anthropic_source(image_url: &Value) -> Option<Value> {
    let url = image_url.get("url").and_then(Value::as_str)?;
    if url.trim().is_empty() {
        return None;
    }
    if let Some((prefix, data)) = url.split_once(";base64,") {
        let media_type = prefix.strip_prefix("data:")?;
        Some(json!({
            "type": "base64",
            "media_type": media_type,
            "data": data
        }))
    } else {
        Some(json!({
            "type": "url",
            "url": url
        }))
    }
}

fn openai_file_to_anthropic_document(file: &Value) -> Option<Value> {
    let filename = file.get("filename").and_then(Value::as_str);
    let source = if let Some(file_id) = file.get("file_id").and_then(Value::as_str) {
        Some(json!({
            "type": "file",
            "file_id": file_id
        }))
    } else if let Some(file_url) = file.get("file_url").and_then(Value::as_str) {
        Some(json!({
            "type": "url",
            "url": file_url
        }))
    } else if let Some(file_data) = file.get("file_data").and_then(Value::as_str) {
        let media_type = filename
            .and_then(|name| {
                name.to_ascii_lowercase()
                    .ends_with(".pdf")
                    .then_some("application/pdf")
            })
            .unwrap_or("application/pdf");
        Some(json!({
            "type": "base64",
            "media_type": media_type,
            "data": file_data
        }))
    } else {
        None
    }?;

    let mut block = Map::new();
    block.insert("type".to_string(), Value::String("document".to_string()));
    block.insert("source".to_string(), source);
    if let Some(filename) = filename {
        block.insert("title".to_string(), Value::String(filename.to_string()));
    }
    Some(Value::Object(block))
}

fn openai_chat_content_part_to_anthropic_block(part: &Value) -> Option<Value> {
    match part.get("type").and_then(Value::as_str) {
        Some("text") => Some(json!({
            "type": "text",
            "text": part.get("text").and_then(Value::as_str).unwrap_or_default()
        })),
        Some("image_url") => Some(json!({
            "type": "image",
            "source": openai_image_url_to_anthropic_source(part.get("image_url")?)?
        })),
        Some("file") => openai_file_to_anthropic_document(part.get("file")?),
        _ => None,
    }
}

fn is_empty_text_block(block: &Value) -> bool {
    block.get("type").and_then(Value::as_str) == Some("text")
        && block
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .is_empty()
}

/// Map an OpenAI chat `tool` message's content to Anthropic `tool_result`
/// content. The Chat spec types this field as a string, but some providers
/// echo tool-produced media (screenshots, generated files) as a parts array;
/// images/files become `image`/`document` blocks so the attachment survives
/// the hop instead of being flattened to text.
fn openai_chat_tool_content_to_anthropic(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Array(parts)) => {
            let blocks = parts
                .iter()
                .filter_map(|part| {
                    openai_chat_content_part_to_anthropic_block(part).or_else(|| {
                        // Unknown part kinds keep their text (if any) and are
                        // never stringified — a raw base64 payload must not
                        // re-enter the prompt as text.
                        let text = extract_text(part);
                        (!text.trim().is_empty()).then(|| json!({ "type": "text", "text": text }))
                    })
                })
                .filter(|block| !is_empty_text_block(block))
                .collect::<Vec<_>>();
            if blocks.is_empty() {
                Value::String(String::new())
            } else {
                Value::Array(blocks)
            }
        }
        Some(other) => {
            // Non-array content is typed as a string; a blank one must not
            // become an empty text block (Anthropic rejects those).
            let text = extract_text(other);
            if text.trim().is_empty() {
                Value::String(String::new())
            } else {
                Value::Array(vec![json!({ "type": "text", "text": text })])
            }
        }
        None => {
            // Missing tool content must behave like every other blank case:
            // an empty string is valid tool_result content, an empty text
            // block is not (Anthropic rejects those).
            Value::String(String::new())
        }
    }
}

fn openai_response_content_part_to_anthropic_block(part: &Value) -> Option<Value> {
    match part.get("type").and_then(Value::as_str) {
        Some("input_text") | Some("output_text") | Some("text") => Some(json!({
            "type": "text",
            "text": part.get("text").and_then(Value::as_str).unwrap_or_default()
        })),
        Some("input_image") => Some(json!({
            "type": "image",
            "source": openai_image_url_to_anthropic_source(&json!({
                "url": part.get("image_url").and_then(Value::as_str).unwrap_or_default()
            }))?
        })),
        Some("input_file") => {
            let mut file = Map::new();
            if let Some(value) = part.get("file_id").cloned() {
                file.insert("file_id".to_string(), value);
            }
            if let Some(value) = part.get("file_url").cloned() {
                file.insert("file_url".to_string(), value);
            }
            if let Some(value) = part.get("file_data").cloned() {
                file.insert("file_data".to_string(), value);
            }
            if let Some(value) = part.get("filename").cloned() {
                file.insert("filename".to_string(), value);
            }
            openai_file_to_anthropic_document(&Value::Object(file))
        }
        _ => None,
    }
}

fn anthropic_reasoning_text(block: &Value) -> Option<String> {
    match block.get("type").and_then(Value::as_str) {
        Some("thinking") => block
            .get("thinking")
            .or_else(|| block.get("text"))
            .and_then(Value::as_str)
            .map(ToString::to_string),
        Some("redacted_thinking") => Some("[redacted thinking]".to_string()),
        _ => None,
    }
}

/// Anthropic `thinking` / `output_config.effort` → OpenAI `reasoning` object.
///
/// Effort policy: recognized levels (`none`/`minimal`/`low`/`medium`/`high`/
/// `xhigh`/`max`) are forwarded verbatim, including `xhigh` and `max`. The
/// target model is not known at this layer, so clamping is deferred to
/// [`normalize_openai_request_for_target`], which resolves the model's
/// supported ladder from [`reasoning_efforts_for_model`]:
///
/// - GPT-6.2 Astra/Sol reject `none`/`minimal` on both protocols and `max` on
///   Chat Completions; `minimal` clamps to `low` and an unsupported `none` is
///   omitted so the upstream default applies.
/// - GPT-6.1 Terra / GPT-6 Luna accept `none` through `xhigh` on Chat
///   Completions, plus `max` on Responses.
/// - o-series / GPT-5 (and unrecognized GPT-6 variants) keep the legacy
///   heuristic: `minimal` passes through, `xhigh`/`max` clamp to `high`.
///
/// Unknown effort strings fall back to `medium` rather than being sent
/// upstream where they would 400.
fn anthropic_thinking_to_openai_reasoning(body: &Value) -> Option<Value> {
    let thinking = body.get("thinking");
    // An explicit disable wins over `output_config.effort`: clients that keep
    // a global effort while toggling thinking off expect reasoning to stay
    // off. This mirrors `openai_request_to_anthropic_thinking`.
    let explicitly_disabled = match thinking {
        Some(Value::Bool(false)) | Some(Value::Null) => true,
        Some(Value::String(text)) => matches!(
            text.to_ascii_lowercase().as_str(),
            "disabled" | "off" | "none"
        ),
        Some(Value::Object(map)) => {
            let kind = map.get("type").and_then(Value::as_str);
            matches!(kind, Some("disabled") | Some("off"))
                || map.get("enabled") == Some(&Value::Bool(false))
        }
        _ => false,
    };
    if explicitly_disabled {
        return None;
    }
    let explicit_effort = body
        .get("output_config")
        .and_then(|config| config.get("effort"))
        .or_else(|| thinking.and_then(|value| value.get("effort")))
        .and_then(Value::as_str);
    let thinking_requested = match thinking {
        None | Some(Value::Null) => false,
        Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(Value::String(text)) => {
            !text.trim().is_empty()
                && !matches!(
                    text.to_ascii_lowercase().as_str(),
                    "disabled" | "off" | "none"
                )
        }
        Some(Value::Object(map)) => {
            let kind = map.get("type").and_then(Value::as_str);
            !matches!(kind, Some("disabled") | Some("off"))
                && map.get("enabled") != Some(&Value::Bool(false))
                && (kind.is_some() || !map.is_empty())
        }
        _ => false,
    };
    if !thinking_requested && explicit_effort.is_none() {
        return None;
    }

    let effort = explicit_effort
        .map(|value| value.to_ascii_lowercase())
        .map(|value| match value.as_str() {
            // Forward the requested level; clamping to the target model's
            // supported ladder happens in the capability pass (see the doc
            // comment above). `xhigh`/`max` survive here so GPT-6 can keep
            // them, while the legacy heuristic clamps them to `high` later.
            "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" => value,
            _ => "medium".to_string(),
        })
        .unwrap_or_else(|| {
            thinking
                .and_then(|value| value.get("budget_tokens"))
                .and_then(Value::as_i64)
                .map(|budget| match budget {
                    0..=1024 => "low",
                    1025..=8192 => "medium",
                    _ => "high",
                })
                .unwrap_or("medium")
                .to_string()
        });
    let summary = thinking
        .and_then(|value| value.get("summary"))
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "auto" | "concise" | "detailed"))
        .unwrap_or("auto");

    let mut reasoning = Map::new();
    reasoning.insert("effort".to_string(), Value::String(effort));
    reasoning.insert("summary".to_string(), Value::String(summary.to_string()));
    Some(Value::Object(reasoning))
}

/// Map an OpenAI Chat/Responses reasoning request onto Anthropic's `thinking`
/// config. Anthropic requires `budget_tokens` on an `enabled` thinking block,
/// so an unqualified `{ "type": "enabled" }` is rejected upstream. Explicit
/// Anthropic-style `budget_tokens` wins; otherwise `reasoning_effort` /
/// `reasoning.effort` select a budget. `none`/`off` disable thinking.
fn openai_request_to_anthropic_thinking(body: &Value, max_tokens: Option<i64>) -> Option<Value> {
    let explicit = body.get("thinking");
    if let Some(thinking) = explicit {
        match thinking {
            Value::Bool(false) | Value::Null => return None,
            Value::String(value)
                if matches!(
                    value.to_ascii_lowercase().as_str(),
                    "disabled" | "off" | "none"
                ) =>
            {
                return None;
            }
            Value::Object(map) => {
                let kind = map.get("type").and_then(Value::as_str);
                if matches!(kind, Some("disabled") | Some("off"))
                    || map.get("enabled") == Some(&Value::Bool(false))
                {
                    return None;
                }
                if let Some(budget) = map
                    .get("budget_tokens")
                    .and_then(Value::as_i64)
                    .filter(|budget| *budget > 0)
                {
                    return clamp_anthropic_thinking_budget(budget, max_tokens);
                }
            }
            _ => {}
        }
    }

    let effort = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .or_else(|| {
            body.get("reasoning")
                .and_then(|reasoning| reasoning.get("effort"))
                .and_then(Value::as_str)
        })
        .map(|effort| effort.to_ascii_lowercase());
    if matches!(effort.as_deref(), Some("none" | "off" | "disabled")) {
        return None;
    }

    let requested = effort.is_some() || explicit.is_some() || body.get("reasoning").is_some();
    if !requested {
        return None;
    }

    let budget = match effort.as_deref() {
        Some("minimal" | "low") => 1024,
        Some("high" | "xhigh" | "max") => 4096,
        _ => 2048,
    };
    clamp_anthropic_thinking_budget(budget, max_tokens)
}

fn clamp_anthropic_thinking_budget(budget: i64, max_tokens: Option<i64>) -> Option<Value> {
    // Anthropic requires `budget_tokens` to be at least 1024 and smaller than
    // `max_tokens`; otherwise the whole request is rejected.
    let max_tokens = max_tokens.unwrap_or(4096);
    let budget = budget.min(max_tokens.saturating_sub(1));
    if budget < 1024 {
        return None;
    }
    Some(json!({ "type": "enabled", "budget_tokens": budget }))
}

fn openai_reasoning_item_from_anthropic_block(block: &Value, index: usize) -> Option<Value> {
    let text = anthropic_reasoning_text(block)?;
    if text.trim().is_empty() {
        return None;
    }
    let id = block
        .get("id")
        .or_else(|| block.get("signature"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("rs_cc_gw_{index}"));
    Some(json!({
        "type": "reasoning",
        "id": id,
        "summary": [{
            "type": "summary_text",
            "text": text
        }]
    }))
}

fn openai_reasoning_text(block: &Value) -> Option<String> {
    let mut parts = Vec::new();
    for item in block
        .get("summary")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(text) = item
            .get("text")
            .or_else(|| item.get("content"))
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
        {
            parts.push(text.to_string());
        }
    }
    for item in block
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(text) = item
            .get("text")
            .or_else(|| item.get("content"))
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
        {
            parts.push(text.to_string());
        }
    }
    if parts.is_empty() {
        block
            .get("reasoning_content")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(ToString::to_string)
    } else {
        Some(parts.join("\n"))
    }
}

/// Prefix for the legacy (unauthenticated) reasoning-state envelope. Still
/// produced when no signing key is configured (unit tests) and decoded only
/// in that mode; production always signs with [`REASONING_SIGNATURE_PREFIX_V2`].
pub const REASONING_SIGNATURE_PREFIX: &str = "ccgw-r1.";

/// Prefix for the authenticated reasoning-state envelope:
/// `ccgw-r2.<base64url(payload)>.<base64url(hmac_sha256(payload))>`.
pub const REASONING_SIGNATURE_PREFIX_V2: &str = "ccgw-r2.";

/// Upper bound on a signature we are willing to decode. Real envelopes are a
/// few KiB; anything larger is either corruption or a memory-exhaustion
/// attempt and is rejected before base64 decoding.
pub const MAX_REASONING_SIGNATURE_BYTES: usize = 1024 * 1024;

/// Everything the signature is bound to, serialized into the MAC-covered
/// envelope. Provider/model/protocol and the base URL come from admin config;
/// the credential is represented only by its SHA-256 fingerprint so the key
/// itself never enters a signature (which is visible to the client and logs).
/// `client_key_id` is the downstream gateway API key that authorized the
/// request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReasoningSignatureScope {
    pub provider_id: String,
    pub model: String,
    pub target_protocol: String,
    /// SHA-256 hex of the effective upstream API key; empty when the provider
    /// authenticates without an API key.
    pub credential_fingerprint: String,
    pub client_key_id: i64,
    pub base_url: String,
}

impl ReasoningSignatureScope {
    pub fn new(
        provider_id: impl Into<String>,
        model: impl Into<String>,
        target_protocol: impl Into<String>,
        upstream_api_key: Option<&str>,
        client_key_id: i64,
        base_url: impl Into<String>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            model: model.into(),
            target_protocol: target_protocol.into(),
            credential_fingerprint: upstream_credential_fingerprint(upstream_api_key),
            client_key_id,
            base_url: base_url.into(),
        }
    }

    /// Stable serialization of every bound field. Joined with the ASCII unit
    /// separator; none of the inputs are client-controlled or expected to
    /// contain it.
    fn binding_string(&self) -> String {
        [
            self.client_key_id.to_string(),
            self.provider_id.clone(),
            self.model.clone(),
            self.target_protocol.clone(),
            self.credential_fingerprint.clone(),
            self.base_url.clone(),
        ]
        .join("\u{1f}")
    }
}

/// SHA-256 hex of an upstream credential. Used as the credential dimension of
/// a reasoning scope: deterministic, non-reversible, and usable even when the
/// provider rotates named keys.
pub fn upstream_credential_fingerprint(api_key: Option<&str>) -> String {
    let Some(api_key) = api_key.map(str::trim).filter(|key| !key.is_empty()) else {
        return String::new();
    };
    let digest = Sha256::digest(api_key.as_bytes());
    let mut fingerprint = String::with_capacity(digest.len() * 2);
    for byte in digest.iter() {
        use std::fmt::Write as _;
        let _ = write!(fingerprint, "{byte:02x}");
    }
    fingerprint
}

/// Stable, non-reversible `prompt_cache_key` for one reuse scope.
///
/// Cache namespaces must never be shared across tenants or upstream accounts:
/// the key binds the downstream API key id, provider, model, target protocol,
/// upstream credential fingerprint and base URL, then hashes the binding so no
/// plaintext credential or routing detail reaches the upstream. Deterministic
/// across restarts, which is what makes the cache reusable at all.
pub fn prompt_cache_key_for_scope(
    client_key_id: i64,
    provider_id: &str,
    model: &str,
    target_protocol: &str,
    upstream_api_key: Option<&str>,
    base_url: &str,
) -> String {
    let binding = [
        "cc-gw-prompt-cache-v1".to_string(),
        client_key_id.to_string(),
        provider_id.to_string(),
        model.to_string(),
        target_protocol.to_string(),
        upstream_credential_fingerprint(upstream_api_key),
        base_url.to_string(),
    ]
    .join("\u{1f}");
    let digest = Sha256::digest(binding.as_bytes());
    let mut suffix = String::with_capacity(32);
    for byte in digest.iter() {
        use std::fmt::Write as _;
        let _ = write!(suffix, "{byte:02x}");
        if suffix.len() == 32 {
            break;
        }
    }
    format!("ccgw-{suffix}")
}

/// Identity of the Responses backend that produced a reasoning item, packed
/// into the signature. A conversation replayed against a different
/// provider/model/credential must not send an `encrypted_content` blob that
/// would be rejected (or, worse, interpreted by an unrelated account).
///
/// Contexts built with [`Self::new`] are the unsigned legacy form used by unit
/// tests. Production builds signed contexts with [`Self::signed`]; those
/// authenticate the envelope and refuse legacy `ccgw-r1.` signatures.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReasoningSignatureContext {
    provider_id: String,
    model: String,
    signing_key: Option<Arc<[u8; 32]>>,
    scope: Option<ReasoningSignatureScope>,
}

impl ReasoningSignatureContext {
    pub fn new(provider_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            model: model.into(),
            signing_key: None,
            scope: None,
        }
    }

    pub fn signed(key: Arc<[u8; 32]>, scope: ReasoningSignatureScope) -> Self {
        Self {
            provider_id: scope.provider_id.clone(),
            model: scope.model.clone(),
            signing_key: Some(key),
            scope: Some(scope),
        }
    }

    fn signing_key(&self) -> Option<&Arc<[u8; 32]>> {
        self.signing_key.as_ref()
    }

    fn fingerprint(&self) -> Option<String> {
        if self.provider_id.is_empty() && self.model.is_empty() {
            return None;
        }
        Some(format!("{}\u{1f}{}", self.provider_id, self.model))
    }

    fn accepts(&self, fingerprint: Option<&str>) -> bool {
        match self.fingerprint() {
            None => true,
            Some(expected) => fingerprint == Some(expected.as_str()),
        }
    }
}

type ReasoningHmac = Hmac<Sha256>;

fn reasoning_hmac(key: &[u8], payload: &[u8]) -> [u8; 32] {
    let mut mac = ReasoningHmac::new_from_slice(key).expect("HMAC accepts keys of any size");
    mac.update(payload);
    mac.finalize().into_bytes().into()
}

fn verify_reasoning_hmac(key: &[u8], payload: &[u8], expected: &[u8]) -> bool {
    let mut mac = ReasoningHmac::new_from_slice(key).expect("HMAC accepts keys of any size");
    mac.update(payload);
    mac.verify_slice(expected).is_ok()
}

/// Rebuild the minimal replay item the upstream accepts from whichever shape
/// reached us (a raw Responses item on encode, a decoded envelope item on
/// decode). `None` when there is no non-empty `encrypted_content`.
fn pack_reasoning_replay_item(item: &Value) -> Option<Value> {
    let encrypted = item
        .get("encrypted_content")
        .and_then(Value::as_str)?
        .trim();
    if encrypted.is_empty() {
        return None;
    }

    let mut replay = Map::new();
    replay.insert("type".to_string(), Value::String("reasoning".to_string()));
    if let Some(id) = item
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        replay.insert("id".to_string(), Value::String(id.to_string()));
    }
    replay.insert(
        "encrypted_content".to_string(),
        Value::String(encrypted.to_string()),
    );
    if let Some(summary) = item.get("summary").cloned() {
        replay.insert("summary".to_string(), summary);
    }
    Some(Value::Object(replay))
}

fn decode_reasoning_replay_item(item: &Value) -> Option<Value> {
    if item.get("type").and_then(Value::as_str) != Some("reasoning") {
        return None;
    }
    pack_reasoning_replay_item(item)
}

/// Pack the original Responses reasoning item into a single signature string.
/// The item is replayed verbatim (`id` + `encrypted_content` + `summary`) so the
/// upstream can verify it; no synthetic id is ever invented by the gateway.
///
/// With a signed context this emits the authenticated `ccgw-r2.` envelope.
/// Without one it falls back to the legacy unauthenticated `ccgw-r1.` shape so
/// existing unit tests (and hypothetical non-proxy callers) keep working.
pub(crate) fn encode_openai_reasoning_signature(
    item: &Value,
    context: Option<&ReasoningSignatureContext>,
) -> Option<String> {
    let replay = pack_reasoning_replay_item(item)?;

    if let Some((key, scope)) = context.and_then(|context| {
        context
            .signing_key()
            .and_then(|key| context.scope.as_ref().map(|scope| (key, scope)))
    }) {
        let payload = json!({
            "v": 2,
            "scope": scope.binding_string(),
            "item": replay,
        });
        let payload_bytes = serde_json::to_vec(&payload).ok()?;
        let mac = reasoning_hmac(key.as_ref(), &payload_bytes);
        return Some(format!(
            "{REASONING_SIGNATURE_PREFIX_V2}{}.{}",
            URL_SAFE_NO_PAD.encode(payload_bytes),
            URL_SAFE_NO_PAD.encode(mac)
        ));
    }

    let mut payload = Map::new();
    payload.insert("v".to_string(), json!(1));
    if let Some(fingerprint) = context.and_then(ReasoningSignatureContext::fingerprint) {
        payload.insert("fp".to_string(), Value::String(fingerprint));
    }
    payload.insert("item".to_string(), replay);

    let bytes = serde_json::to_vec(&Value::Object(payload)).ok()?;
    Some(format!(
        "{REASONING_SIGNATURE_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(bytes)
    ))
}

fn decode_v1_reasoning_signature(
    encoded: &str,
    context: Option<&ReasoningSignatureContext>,
) -> Option<Value> {
    // A gateway with a signing key must never trust an unauthenticated
    // envelope: anyone able to craft one could smuggle an arbitrary
    // `encrypted_content` blob into an upstream request.
    if context.is_some_and(|context| context.signing_key().is_some()) {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let payload: Value = serde_json::from_slice(&bytes).ok()?;
    if payload.get("v").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    if let Some(context) = context {
        if !context.accepts(payload.get("fp").and_then(Value::as_str)) {
            return None;
        }
    }
    decode_reasoning_replay_item(payload.get("item")?)
}

fn decode_v2_reasoning_signature(
    encoded: &str,
    context: &ReasoningSignatureContext,
) -> Option<Value> {
    let (payload_encoded, mac_encoded) = encoded.split_once('.')?;
    let key = context.signing_key()?;
    let scope = context.scope.as_ref()?;
    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_encoded).ok()?;
    let mac = URL_SAFE_NO_PAD.decode(mac_encoded).ok()?;
    if mac.len() != 32 || !verify_reasoning_hmac(key.as_ref(), &payload_bytes, &mac) {
        return None;
    }
    let payload: Value = serde_json::from_slice(&payload_bytes).ok()?;
    if payload.get("v").and_then(Value::as_u64) != Some(2) {
        return None;
    }
    if payload.get("scope").and_then(Value::as_str) != Some(scope.binding_string().as_str()) {
        return None;
    }
    decode_reasoning_replay_item(payload.get("item")?)
}

/// Decode a gateway signature back into a Responses reasoning input item.
/// Returns `None` for foreign signatures, mismatched scopes/fingerprints, and
/// any item that lacks replayable `encrypted_content`.
pub(crate) fn decode_openai_reasoning_signature(
    signature: &str,
    context: Option<&ReasoningSignatureContext>,
) -> Option<Value> {
    let signature = signature.trim();
    if signature.len() > MAX_REASONING_SIGNATURE_BYTES {
        return None;
    }
    if let Some(encoded) = signature.strip_prefix(REASONING_SIGNATURE_PREFIX_V2) {
        return decode_v2_reasoning_signature(encoded, context?);
    }
    if let Some(encoded) = signature.strip_prefix(REASONING_SIGNATURE_PREFIX) {
        return decode_v1_reasoning_signature(encoded, context);
    }
    None
}

pub(crate) fn reasoning_item_from_anthropic_block(
    block: &Value,
    context: Option<&ReasoningSignatureContext>,
) -> Option<Value> {
    let signature = match block.get("type").and_then(Value::as_str) {
        Some("thinking") => block.get("signature").and_then(Value::as_str),
        Some("redacted_thinking") => block.get("data").and_then(Value::as_str),
        _ => None,
    }?;
    decode_openai_reasoning_signature(signature, context)
}

fn append_include_encrypted_reasoning(result: &mut Map<String, Value>) {
    let include = result
        .entry("include".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    let wanted = Value::String("reasoning.encrypted_content".to_string());
    if let Some(array) = include.as_array_mut() {
        if !array.contains(&wanted) {
            array.push(wanted);
        }
    } else {
        *include = Value::Array(vec![wanted]);
    }
}

fn normalize_openai_metadata_value(metadata: &Value) -> Option<Value> {
    let mut normalized = Map::new();
    match metadata {
        Value::Object(map) => {
            for (key, value) in map {
                if normalized.len() >= 16 {
                    break;
                }
                if key.is_empty() || key.len() > 64 {
                    continue;
                }
                let text = match value {
                    Value::String(text) => text.clone(),
                    Value::Number(number) => number.to_string(),
                    Value::Bool(flag) => flag.to_string(),
                    _ => continue,
                };
                if text.len() > 512 {
                    continue;
                }
                normalized.insert(key.clone(), Value::String(text));
            }
        }
        Value::String(text) if !text.is_empty() => {
            normalized.insert("user_id".to_string(), Value::String(text.clone()));
        }
        _ => {}
    }
    (!normalized.is_empty()).then_some(Value::Object(normalized))
}

fn normalize_openai_metadata(body: &mut Map<String, Value>) {
    match body
        .get("metadata")
        .and_then(normalize_openai_metadata_value)
    {
        Some(normalized) => {
            body.insert("metadata".to_string(), normalized);
        }
        None => {
            body.remove("metadata");
        }
    }
}

/// Whether `model` belongs to an OpenAI reasoning family the gateway knows how
/// to normalize. The GPT-6 family is recognized alongside o-series / GPT-5.
fn is_openai_reasoning_model(model: &str) -> bool {
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    name.starts_with("o1")
        || name.starts_with("o3")
        || name.starts_with("o4")
        // `gpt-5-chat-latest` is the non-reasoning Chat variant; it rejects
        // `reasoning_effort` and must not inherit GPT-5's treatment.
        || (name.starts_with("gpt-5") && !name.starts_with("gpt-5-chat"))
        || name.starts_with("gpt-6")
}

/// GPT-6.1 Terra / GPT-6 Luna on Chat Completions: `none` through `xhigh`.
/// Chat Completions rejects `max` (`xhigh` is the highest accepted level), and
/// `minimal` is not part of this ladder.
const GPT6_FULL_EFFORTS: &[&str] = &["none", "low", "medium", "high", "xhigh"];
/// GPT-6.1 Terra / GPT-6 Luna on Responses: the same ladder plus `max`.
const GPT6_FULL_EFFORTS_RESPONSES: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
/// GPT-6.2 Astra / Sol on Chat Completions: reject `none`, `minimal` and `max`.
const GPT6_2_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];
/// GPT-6.2 Astra / Sol on Responses: the same ladder plus `max`.
const GPT6_2_EFFORTS_RESPONSES: &[&str] = &["low", "medium", "high", "xhigh", "max"];
/// Pre-GPT-6 heuristic shared by o-series, GPT-5 and unrecognized GPT-6
/// variants: `minimal` is accepted, `xhigh`/`max` clamp to `high`.
const LEGACY_REASONING_EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high"];

/// Resolve the ascending effort ladder a target model accepts, or `None` when
/// the model is not a known reasoning family (sampling stays meaningful).
///
/// The table is deliberately small: only model families with a confirmed
/// difference are listed. Unknown GPT-6 variants keep the legacy heuristic
/// instead of guessing a new ladder. Chat Completions and Responses differ for
/// GPT-6: both reject `max` on Chat Completions, while Responses accepts it.
fn reasoning_efforts_for_model(
    model: &str,
    protocol: ProviderProtocol,
) -> Option<&'static [&'static str]> {
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    let responses = protocol == ProviderProtocol::OpenAiResponses;
    if name.starts_with("gpt-6.2-astra") || name.starts_with("gpt-6.2-sol") {
        Some(if responses {
            GPT6_2_EFFORTS_RESPONSES
        } else {
            GPT6_2_EFFORTS
        })
    } else if name.starts_with("gpt-6.1-terra") || name.starts_with("gpt-6-luna") {
        Some(if responses {
            GPT6_FULL_EFFORTS_RESPONSES
        } else {
            GPT6_FULL_EFFORTS
        })
    } else if is_openai_reasoning_model(&name) {
        Some(LEGACY_REASONING_EFFORTS)
    } else {
        None
    }
}

/// Whether the target model has a confirmed reasoning-effort ladder. Callers
/// use this before forwarding gateway-authored reasoning parameters: an
/// unknown model may reject the field outright, and the gateway must not guess.
pub fn openai_model_supports_reasoning_effort(model: &str, protocol: ProviderProtocol) -> bool {
    reasoning_efforts_for_model(model, protocol).is_some()
}

/// Whether the target model belongs to a family whose Responses API bills
/// top-level `instructions` as uncached input and expects reusable
/// instructions to sit inside `input` as a `developer` message (GPT-6.2+).
///
/// Only confirmed official OpenAI models qualify. Older families and
/// third-party compatible endpoints keep the legacy `instructions` shape.
pub fn openai_model_uses_cached_developer_instructions(model: &str) -> bool {
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    let Some(version) = name.strip_prefix("gpt-") else {
        return false;
    };
    // Take the numeric family before any variant suffix: `6.2-sol`,
    // `6.2-astra-2026-05`, `6-luna`, `7`.
    let family = version.split('-').next().unwrap_or(version);
    let mut parts = family.split('.');
    let Some(Ok(major)) = parts.next().map(str::parse::<u32>) else {
        return false;
    };
    let minor = parts.next().map(str::parse::<u32>);
    match (major, minor) {
        (6, Some(Ok(minor))) => minor >= 2,
        (6, _) => false,
        (major, _) => major > 6,
    }
}

/// Clamp a requested effort onto a model's supported ladder.
///
/// `None` means "omit the reasoning config": the only case is `none` on a
/// model that rejects it, where forwarding the literal would 400 and the
/// upstream default (reasoning on) is the safest deterministic outcome.
fn clamp_reasoning_effort(
    requested: &str,
    efforts: &'static [&'static str],
) -> Option<&'static str> {
    if let Some(supported) = efforts.iter().copied().find(|level| *level == requested) {
        return Some(supported);
    }
    match requested {
        "none" => None,
        // `minimal` sits below GPT-6.2's lowest rung: clamp up to the lowest
        // available level rather than silently disabling reasoning.
        "minimal" => efforts.iter().copied().find(|level| *level != "none"),
        // `xhigh`/`max` clamp down to the strongest supported level.
        "xhigh" | "max" => efforts.last().copied(),
        // Unrecognized levels settle on `medium` (or the nearest rung).
        _ => efforts
            .iter()
            .copied()
            .find(|level| *level == "medium")
            .or_else(|| efforts.iter().copied().find(|level| *level == "high"))
            .or_else(|| efforts.last().copied()),
    }
}

/// Whether reasoning ends up active upstream after effort normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReasoningState {
    /// Not a known reasoning family: do not touch sampling parameters.
    Unsupported,
    /// Reasoning explicitly disabled (`effort: "none"`); sampling is valid.
    Disabled,
    /// Reasoning on: an explicit effort, or the model's non-none default.
    Active,
}

fn write_reasoning_effort(body: &mut Map<String, Value>, effort: &str) {
    if let Some(reasoning) = body.get_mut("reasoning").and_then(Value::as_object_mut) {
        if reasoning.contains_key("effort") {
            reasoning.insert("effort".to_string(), Value::String(effort.to_string()));
        }
    }
    if body.contains_key("reasoning_effort") {
        body.insert(
            "reasoning_effort".to_string(),
            Value::String(effort.to_string()),
        );
    }
}

/// Resolve the request's effective effort against the target model's ladder,
/// rewriting the wire field(s) in place. The returned state decides sampling
/// compatibility.
fn normalize_reasoning_effort(
    body: &mut Map<String, Value>,
    model: &str,
    protocol: ProviderProtocol,
) -> ReasoningState {
    let Some(efforts) = reasoning_efforts_for_model(model, protocol) else {
        return ReasoningState::Unsupported;
    };
    let nested_effort = body
        .get("reasoning")
        .and_then(|reasoning| reasoning.get("effort"))
        .and_then(Value::as_str);
    let flat_effort = body.get("reasoning_effort").and_then(Value::as_str);
    let Some(requested) = nested_effort.or(flat_effort).map(str::to_ascii_lowercase) else {
        // A reasoning family's default effort is never `none` (o-series and
        // GPT-5 default to medium), so sampling is already incompatible.
        return ReasoningState::Active;
    };
    match clamp_reasoning_effort(&requested, efforts) {
        Some(effort) => {
            write_reasoning_effort(body, effort);
            if effort == "none" {
                ReasoningState::Disabled
            } else {
                ReasoningState::Active
            }
        }
        None => {
            // The model rejects `none`; drop the whole config so the upstream
            // default applies instead of forwarding an invalid literal.
            body.remove("reasoning");
            body.remove("reasoning_effort");
            ReasoningState::Active
        }
    }
}

/// Reasoning models on Chat Completions only accept `max_completion_tokens`;
/// forwarding Anthropic's `max_tokens` verbatim (or a client's) makes the
/// upstream reject the whole request. Applied to bodies the gateway owns —
/// native third-party passthrough is never rewritten.
fn rename_max_tokens_for_reasoning_model(body: &mut Map<String, Value>, model: &str) {
    if body.contains_key("max_completion_tokens") {
        body.remove("max_tokens");
        return;
    }
    if !is_openai_reasoning_model(model) {
        return;
    }
    if let Some(value) = body.remove("max_tokens") {
        body.insert("max_completion_tokens".to_string(), value);
    }
}

/// Families known to reject any reasoning parameter. Used to drop
/// gateway-authored effort when an Anthropic `thinking` request is routed to a
/// non-reasoning Chat model; unknown names are left untouched so future
/// reasoning models are not silently stripped.
fn is_known_non_reasoning_openai_model(model: &str) -> bool {
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    ["gpt-4", "gpt-3.5", "gpt-35", "chatgpt-4"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn remove_openai_logprobs_include(body: &mut Map<String, Value>) {
    if let Some(include) = body.get_mut("include").and_then(Value::as_array_mut) {
        include.retain(|entry| {
            !entry
                .as_str()
                .is_some_and(|value| value.to_ascii_lowercase().contains("logprobs"))
        });
    }
}

fn normalize_openai_reasoning_sampling(
    body: &mut Map<String, Value>,
    model: &str,
    protocol: ProviderProtocol,
    policy: OpenAiTargetPolicy,
) {
    if !matches!(
        protocol,
        ProviderProtocol::OpenAiChatCompletions | ProviderProtocol::OpenAiResponses
    ) {
        return;
    }
    // Third-party native passthrough: the gateway neither knows the upstream's
    // capabilities nor authored the reasoning parameter, so never rewrite a
    // deliberate client request.
    if policy == OpenAiTargetPolicy::NativePassthrough {
        return;
    }
    if normalize_reasoning_effort(body, model, protocol) != ReasoningState::Active {
        // Non-reasoning targets reject reasoning parameters outright. The
        // gateway authored them for a converted Anthropic `thinking` request,
        // so drop them instead of forwarding a field the upstream 400s on.
        if reasoning_efforts_for_model(model, protocol).is_none()
            && is_known_non_reasoning_openai_model(model)
        {
            body.remove("reasoning");
            body.remove("reasoning_effort");
        }
        return;
    }
    // When reasoning is active (explicitly requested, requested by protocol
    // conversion, or the model default), fixed sampling is incompatible with
    // the OpenAI contract. The decision follows the *effective* effort, not
    // the presence of a field. Converted third-party bodies are included: the
    // gateway authored their reasoning parameter.
    for key in [
        "temperature",
        "top_p",
        "logprobs",
        "top_logprobs",
        "presence_penalty",
        "frequency_penalty",
        "logit_bias",
    ] {
        body.remove(key);
    }
    if protocol == ProviderProtocol::OpenAiResponses {
        remove_openai_logprobs_include(body);
    }
}

/// How much of the OpenAI capability contract to enforce for a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAiTargetPolicy {
    /// Official OpenAI endpoint (`api.openai.com`). The model ladder and
    /// sampling rules are authoritative.
    Official,
    /// Third-party OpenAI-compatible provider reached through protocol
    /// conversion: the gateway authored the reasoning parameter, so resolve it
    /// against the model and drop incompatible sampling.
    Converted,
    /// Third-party OpenAI-compatible provider reached in its native protocol.
    /// Its capabilities are unknown; the body is forwarded untouched.
    NativePassthrough,
}

/// Apply the capability normalization every OpenAI-target request needs,
/// regardless of whether the body was converted or passed through. Kept
/// separate from the converters so same-protocol traffic gets the same guard.
///
/// `metadata` is normalized for every policy (OpenAI requires a flat string
/// map; this was the historical behavior). Reasoning-effort and
/// sampling-parameter rewriting is governed by `policy`.
pub fn normalize_openai_request_for_target(
    body: &mut Value,
    model: &str,
    protocol: ProviderProtocol,
    policy: OpenAiTargetPolicy,
) {
    // Anthropic and Gemini bodies are not OpenAI-shaped: metadata/reasoning
    // normalization must never touch them (Gemini passthrough is field-level).
    if matches!(
        protocol,
        ProviderProtocol::AnthropicMessages | ProviderProtocol::Gemini
    ) {
        return;
    }
    let Some(map) = body.as_object_mut() else {
        return;
    };
    normalize_openai_metadata(map);
    if policy != OpenAiTargetPolicy::NativePassthrough
        && protocol == ProviderProtocol::OpenAiChatCompletions
    {
        rename_max_tokens_for_reasoning_model(map, model);
    }
    normalize_openai_reasoning_sampling(map, model, protocol, policy);
}

pub fn openai_error_to_anthropic(body: &Value) -> Value {
    let error = body.get("error").unwrap_or(body);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .unwrap_or("upstream request failed");
    let error_type = error
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("api_error");

    json!({
        "type": "error",
        "error": {
            "type": error_type,
            "message": message
        }
    })
}

pub fn anthropic_error_to_openai(body: &Value) -> Value {
    let error = body.get("error").unwrap_or(body);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| body.get("message").and_then(Value::as_str))
        .or_else(|| error.as_str())
        .unwrap_or("upstream request failed");
    let error_type = error
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("api_error");
    let code = error.get("code").cloned().unwrap_or(Value::Null);

    json!({
        "error": {
            "message": message,
            "type": error_type,
            "code": code,
            "param": Value::Null
        }
    })
}

/// OpenAI's two wire formats serialize function tools differently: Chat
/// Completions nests `name`/`parameters` under a `function` object, while the
/// Responses API expects them flattened onto the tool item itself. Tool choice
/// object form differs the same way. Keep the distinction explicit so one
/// protocol's shape never leaks into the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenAiToolWireFormat {
    ChatCompletions,
    Responses,
}

fn anthropic_tool_choice_to_openai(
    anthropic_tools: Option<&Value>,
    converted_tools: Option<&Value>,
    value: Option<&Value>,
    wire_format: OpenAiToolWireFormat,
) -> Option<Value> {
    let tool_choice = value?;
    // If the request declared tools but every one was dropped (all were
    // Anthropic server tools), there is nothing left to choose between.
    if converted_tools.is_none()
        && anthropic_tools
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty())
    {
        return None;
    }
    match tool_choice {
        Value::String(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Value::String("auto".to_string())),
            "none" => Some(Value::String("none".to_string())),
            "required" | "any" => Some(Value::String("required".to_string())),
            _ => None,
        },
        Value::Object(map) => {
            let kind = map
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            match kind.as_str() {
                "auto" => Some(Value::String("auto".to_string())),
                "none" => Some(Value::String("none".to_string())),
                "required" | "any" => Some(Value::String("required".to_string())),
                "tool" => {
                    let name = map
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|name| !name.is_empty())?;
                    // The forced tool may be an Anthropic server tool that the
                    // OpenAI conversion drops; referencing it would make the
                    // upstream reject the request. With no function tools left,
                    // omit tool_choice entirely.
                    if is_dropped_anthropic_server_tool(anthropic_tools, name) {
                        converted_tools.map(|_| Value::String("auto".to_string()))
                    } else {
                        Some(match wire_format {
                            OpenAiToolWireFormat::ChatCompletions => json!({
                                "type": "function",
                                "function": { "name": name }
                            }),
                            OpenAiToolWireFormat::Responses => json!({
                                "type": "function",
                                "name": name
                            }),
                        })
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn anthropic_parallel_tool_calls(value: Option<&Value>) -> Option<Value> {
    let disabled = value
        .and_then(Value::as_object)
        .and_then(|tool_choice| tool_choice.get("disable_parallel_tool_use"))
        .and_then(Value::as_bool)?;
    Some(Value::Bool(!disabled))
}

fn openai_tool_choice_to_anthropic(
    value: Option<&Value>,
    parallel_tool_calls: Option<&Value>,
    has_tools: bool,
) -> Option<Value> {
    let disable_parallel_tool_use =
        matches!(parallel_tool_calls.and_then(Value::as_bool), Some(false));

    let apply_parallel_flag = |tool_choice: Value| {
        if !disable_parallel_tool_use {
            return tool_choice;
        }

        let mut map = tool_choice.as_object().cloned().unwrap_or_default();
        map.insert("disable_parallel_tool_use".to_string(), Value::Bool(true));
        Value::Object(map)
    };

    let tool_choice = match value {
        Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(json!({ "type": "auto" })),
            "none" => Some(json!({ "type": "none" })),
            "required" => Some(json!({ "type": "any" })),
            _ => None,
        },
        Some(Value::Object(map)) => match map
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "function" => map
                .get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                .map(|name| {
                    json!({
                        "type": "tool",
                        "name": name
                    })
                }),
            _ => None,
        },
        None if disable_parallel_tool_use && has_tools => Some(json!({ "type": "auto" })),
        _ => None,
    }?;

    Some(apply_parallel_flag(tool_choice))
}

/// Anthropic built-in server tools (`web_search_20250305`, `web_fetch_…`,
/// `code_execution_…`, …) are executed by Anthropic's API, not by the client.
/// They carry no `input_schema`, so they cannot be forwarded to an OpenAI-wire
/// upstream as function tools: strict providers reject an empty `parameters`
/// ("must be a JSON Schema of type object") — and even a synthesized schema
/// could not be executed upstream.
fn is_anthropic_server_tool(tool: &Value) -> bool {
    let Some(object) = tool.as_object() else {
        return false;
    };
    // Client-side (custom) tools always carry a schema object. A null or
    // non-object `input_schema` alongside a date-versioned type is still a
    // server tool, not something an OpenAI upstream can execute.
    if object.get("input_schema").is_some_and(Value::is_object) {
        return false;
    }
    match object.get("type").and_then(Value::as_str) {
        None | Some("custom") => false,
        Some(kind) => kind.rsplit_once('_').is_some_and(|(_, suffix)| {
            suffix.len() == 8 && suffix.bytes().all(|byte| byte.is_ascii_digit())
        }),
    }
}

fn is_dropped_anthropic_server_tool(tools: Option<&Value>, name: &str) -> bool {
    tools
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|tool| {
            is_anthropic_server_tool(tool) && tool.get("name").and_then(Value::as_str) == Some(name)
        })
}

/// OpenAI requires `function.parameters` to be a JSON Schema object; absent or
/// empty schemas are rejected by strict upstreams. Default to an object schema
/// and fill in the required `type`/`properties` when the caller omitted them.
fn openai_tool_parameters(schema: Option<&Value>) -> Value {
    match schema {
        Some(Value::Object(map)) => {
            let mut map = map.clone();
            map.entry("type")
                .or_insert_with(|| Value::String("object".to_string()));
            map.entry("properties")
                .or_insert_with(|| Value::Object(Map::new()));
            Value::Object(map)
        }
        _ => json!({ "type": "object", "properties": {} }),
    }
}

fn openai_tools_to_anthropic(value: Option<&Value>) -> Option<Value> {
    let tools = value?.as_array()?;
    let mapped = tools
        .iter()
        .filter_map(|tool| {
            let object = tool.as_object()?;
            let function = object.get("function").unwrap_or(tool);
            let mut mapped = json!({
                "type": "tool",
                "name": function.get("name").and_then(Value::as_str).unwrap_or("tool"),
                "input_schema": openai_tool_parameters(function.get("parameters"))
            });
            if let Some(description) = function.get("description").and_then(Value::as_str) {
                mapped["description"] = Value::String(description.to_string());
            }
            Some(mapped)
        })
        .collect::<Vec<_>>();

    if mapped.is_empty() {
        None
    } else {
        Some(Value::Array(mapped))
    }
}

fn anthropic_tools_to_openai(value: Option<&Value>) -> Option<Value> {
    let tools = value?.as_array()?;
    let mapped = tools
        .iter()
        .filter_map(|tool| {
            let object = tool.as_object()?;
            // Server-side tools have no OpenAI-wire equivalent.
            if is_anthropic_server_tool(tool) {
                return None;
            }
            let mut function = Map::new();
            function.insert(
                "name".to_string(),
                object
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|name| Value::String(name.to_string()))
                    .unwrap_or_else(|| Value::String("tool".to_string())),
            );
            if let Some(description) = object.get("description").and_then(Value::as_str) {
                function.insert(
                    "description".to_string(),
                    Value::String(description.to_string()),
                );
            }
            function.insert(
                "parameters".to_string(),
                openai_tool_parameters(object.get("input_schema")),
            );
            Some(json!({
                "type": "function",
                "function": Value::Object(function)
            }))
        })
        .collect::<Vec<_>>();

    if mapped.is_empty() {
        None
    } else {
        Some(Value::Array(mapped))
    }
}

/// Responses API variant of [`anthropic_tools_to_openai`]: function tools are
/// flat (`type`/`name`/`parameters` on the item), not nested under `function`.
/// `strict` is pinned to `false` because Anthropic's `input_schema` is arbitrary
/// JSON Schema; claiming strict mode without validating it against OpenAI's
/// strict-schema subset makes strict upstreams reject the tool.
fn anthropic_tools_to_openai_responses(value: Option<&Value>) -> Option<Value> {
    let tools = value?.as_array()?;
    let mapped = tools
        .iter()
        .filter_map(|tool| {
            let object = tool.as_object()?;
            // Server-side tools have no OpenAI-wire equivalent.
            if is_anthropic_server_tool(tool) {
                return None;
            }
            let mut mapped = Map::new();
            mapped.insert("type".to_string(), Value::String("function".to_string()));
            mapped.insert(
                "name".to_string(),
                object
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|name| Value::String(name.to_string()))
                    .unwrap_or_else(|| Value::String("tool".to_string())),
            );
            if let Some(description) = object.get("description").and_then(Value::as_str) {
                mapped.insert(
                    "description".to_string(),
                    Value::String(description.to_string()),
                );
            }
            mapped.insert(
                "parameters".to_string(),
                openai_tool_parameters(object.get("input_schema")),
            );
            mapped.insert("strict".to_string(), Value::Bool(false));
            Some(Value::Object(mapped))
        })
        .collect::<Vec<_>>();

    if mapped.is_empty() {
        None
    } else {
        Some(Value::Array(mapped))
    }
}

fn openai_function_output_to_anthropic_tool_result_content(value: Option<&Value>) -> Value {
    match value.cloned().unwrap_or(Value::Null) {
        Value::String(text) => Value::String(text),
        Value::Array(items) => {
            // `output` may carry `input_image`/`input_file` parts (tool results
            // that produce media). Map them into `tool_result.content` blocks
            // so the attachment is not dropped on the way to Anthropic.
            let blocks = items
                .iter()
                .filter_map(openai_response_content_part_to_anthropic_block)
                .filter(|block| !is_empty_text_block(block))
                .collect::<Vec<_>>();
            if blocks.is_empty() {
                Value::String(String::new())
            } else {
                Value::Array(blocks)
            }
        }
        Value::Null => Value::String(String::new()),
        other => Value::String(stringify_value(&other)),
    }
}

pub fn anthropic_request_to_openai_chat(body: &Value) -> Value {
    let mut messages = Vec::<Value>::new();

    let system = body.get("system").map(extract_text).unwrap_or_default();
    if !system.trim().is_empty() {
        messages.push(json!({
            "role": "system",
            "content": system
        }));
    }

    for message in body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user");
        let content_blocks = anthropic_message_content_blocks(message, role);

        match role {
            "user" => {
                let mut text_parts = Vec::new();
                let mut content_parts = Vec::new();
                let mut tool_results = Vec::new();
                // Attachments found inside tool results are re-emitted as
                // content parts on the user message that follows the tool
                // messages (OpenAI `tool` content is text-only).
                let mut tool_result_attachments = Vec::new();

                for block in &content_blocks {
                    let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
                    match block_type {
                        "text" | "input_text" => {
                            let text = extract_text(block);
                            if !text.is_empty() {
                                text_parts.push(text.clone());
                                content_parts.push(json!({
                                    "type": "text",
                                    "text": text
                                }));
                            }
                        }
                        "image" | "document" => {
                            if let Some(part) = anthropic_block_to_openai_chat_part(block) {
                                content_parts.push(part);
                            }
                        }
                        "tool_result" => {
                            let tool_use_id = block
                                .get("tool_use_id")
                                .cloned()
                                .unwrap_or(Value::String("tool_result".to_string()));
                            let tool_name = block
                                .get("name")
                                .cloned()
                                .unwrap_or_else(|| tool_use_id.clone());
                            let (mut text, attachments) = anthropic_tool_result_parts(
                                block.get("content"),
                                anthropic_block_to_openai_chat_part,
                            );
                            if text.trim().is_empty() && !attachments.is_empty() {
                                text = ATTACHMENT_ONLY_TOOL_TEXT.to_string();
                            }
                            tool_results.push(json!({
                                "role": "tool",
                                "tool_call_id": tool_use_id,
                                "name": tool_name,
                                "content": text
                            }));
                            tool_result_attachments.extend(attachments);
                        }
                        _ => {}
                    }
                }

                messages.extend(tool_results);
                content_parts.extend(tool_result_attachments);
                let user_text = text_parts.join("\n");
                if !content_parts.is_empty() {
                    messages.push(json!({
                        "role": "user",
                        "content": content_parts
                    }));
                } else if !user_text.trim().is_empty() || content_blocks.is_empty() {
                    messages.push(json!({
                        "role": "user",
                        "content": user_text
                    }));
                }
            }
            "assistant" => {
                let mut text_parts = Vec::new();
                let mut reasoning_parts = Vec::new();
                let mut tool_calls = Vec::new();

                for block in &content_blocks {
                    let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
                    match block_type {
                        "text" | "output_text" => {
                            let text = extract_text(block);
                            if !text.is_empty() {
                                text_parts.push(text);
                            }
                        }
                        "thinking" | "redacted_thinking" => {
                            if let Some(text) = anthropic_reasoning_text(block) {
                                reasoning_parts.push(text);
                            }
                        }
                        "tool_use" => {
                            tool_calls.push(json!({
                                "id": json_string_or(block.get("id"), "tool_call"),
                                "type": "function",
                                "function": {
                                    "name": json_string_or(block.get("name"), "tool"),
                                    "arguments": serde_json::to_string(block.get("input").unwrap_or(&json!({}))).unwrap_or_else(|_| "{}".to_string())
                                }
                            }));
                        }
                        _ => {}
                    }
                }

                let content = if text_parts.is_empty() {
                    Value::Null
                } else {
                    Value::String(text_parts.join("\n"))
                };

                let mut assistant = Map::new();
                assistant.insert("role".to_string(), Value::String("assistant".to_string()));
                assistant.insert("content".to_string(), content);
                if !reasoning_parts.is_empty() {
                    assistant.insert(
                        "reasoning_content".to_string(),
                        Value::String(reasoning_parts.join("\n")),
                    );
                }
                if !tool_calls.is_empty() {
                    assistant.insert("tool_calls".to_string(), Value::Array(tool_calls));
                }
                messages.push(Value::Object(assistant));
            }
            _ => {}
        }
    }

    let mut result = Map::new();
    result.insert("messages".to_string(), Value::Array(messages));
    if let Some(max_tokens) = body.get("max_tokens").cloned() {
        let token_key = if body
            .get("thinking")
            .is_some_and(|value| !matches!(value, Value::Null | Value::Bool(false)))
        {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        result.insert(token_key.to_string(), max_tokens);
    }
    if let Some(temperature) = body.get("temperature").cloned() {
        result.insert("temperature".to_string(), temperature);
    }
    if let Some(stream) = body.get("stream").cloned() {
        result.insert("stream".to_string(), stream);
    }
    let openai_tools = anthropic_tools_to_openai(body.get("tools"));
    if let Some(tool_choice) = anthropic_tool_choice_to_openai(
        body.get("tools"),
        openai_tools.as_ref(),
        body.get("tool_choice"),
        OpenAiToolWireFormat::ChatCompletions,
    ) {
        result.insert("tool_choice".to_string(), tool_choice);
    }
    if let Some(parallel_tool_calls) = anthropic_parallel_tool_calls(body.get("tool_choice")) {
        result.insert("parallel_tool_calls".to_string(), parallel_tool_calls);
    }
    if let Some(tools) = openai_tools {
        result.insert("tools".to_string(), tools);
    }
    if let Some(stop) = body
        .get("stop")
        .cloned()
        .or_else(|| body.get("stop_sequences").cloned())
    {
        result.insert("stop".to_string(), stop);
    }
    for key in [
        "metadata",
        "response_format",
        "parallel_tool_calls",
        "frequency_penalty",
        "presence_penalty",
        "logit_bias",
        "top_p",
        "user",
        "seed",
        "n",
        "options",
    ] {
        if let Some(value) = body.get(key).cloned() {
            result.insert(key.to_string(), value);
        }
    }
    // Chat Completions carries reasoning as a flat `reasoning_effort`, not the
    // Responses `reasoning` object. Without this mapping an Anthropic client's
    // `thinking` / `output_config.effort` is silently dropped on a Chat target
    // and the upstream default effort applies instead. The capability pass
    // (`normalize_openai_request_for_target`) still clamps the value to the
    // target model's ladder and drops incompatible sampling parameters.
    if let Some(effort) = anthropic_thinking_to_openai_reasoning(body)
        .and_then(|reasoning| reasoning.get("effort").cloned())
    {
        result.insert("reasoning_effort".to_string(), effort);
    }
    Value::Object(result)
}

/// Anthropic Messages requires strictly alternating `user`/`assistant` turns.
/// Both OpenAI→Anthropic converters emit one message per OpenAI `tool` message
/// or Responses `function_call` / `function_call_output` item, so parallel tool
/// results (several `tool` messages back-to-back) or consecutive function calls
/// produce same-role-adjacent messages that Anthropic rejects with 400 "roles
/// must alternate". Merge adjacent same-role turns by concatenating content.
fn merge_adjacent_anthropic_messages(messages: Vec<Value>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::with_capacity(messages.len());
    for mut msg in messages {
        let obj = match msg.as_object_mut() {
            Some(obj) => obj,
            None => {
                merged.push(msg);
                continue;
            }
        };
        let role = obj.get("role").and_then(Value::as_str).map(str::to_owned);
        let Some(role) = role else {
            merged.push(msg);
            continue;
        };
        let content = obj
            .remove("content")
            .unwrap_or_else(|| Value::Array(vec![]));
        let mut blocks: Vec<Value> = match content {
            Value::Array(blocks) => blocks,
            other => vec![other],
        };
        let appended = merged.last_mut().is_some_and(|last| {
            if last.get("role").and_then(Value::as_str) != Some(role.as_str()) {
                return false;
            }
            match last.get_mut("content") {
                Some(Value::Array(last_blocks)) => {
                    last_blocks.append(&mut blocks);
                    true
                }
                _ => false,
            }
        });
        if !appended {
            merged.push(json!({ "role": role, "content": Value::Array(blocks) }));
        }
    }
    merged
}

pub fn openai_chat_request_to_anthropic(body: &Value) -> Value {
    let mut system_parts = Vec::new();
    let mut messages = Vec::<Value>::new();

    for message in body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user");

        match role {
            "system" | "developer" => {
                let text = message.get("content").map(extract_text).unwrap_or_default();
                if !text.trim().is_empty() {
                    system_parts.push(text);
                }
            }
            "tool" => {
                let content = openai_chat_tool_content_to_anthropic(message.get("content"));
                messages.push(json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": json_string_or(message.get("tool_call_id"), "tool_result"),
                        "content": content
                    }]
                }));
            }
            "assistant" => {
                let mut blocks = Vec::<Value>::new();
                if let Some(parts) = message.get("content").and_then(Value::as_array) {
                    for part in parts {
                        if let Some(block) = openai_chat_content_part_to_anthropic_block(part) {
                            blocks.push(block);
                        }
                    }
                } else {
                    let text = message.get("content").map(extract_text).unwrap_or_default();
                    if !text.trim().is_empty() {
                        blocks.push(json!({ "type": "text", "text": text }));
                    }
                }
                if let Some(reasoning) = message.get("reasoning_content").and_then(Value::as_str) {
                    // OpenAI `reasoning_content` carries thinking text without the
                    // cryptographic `signature` Anthropic mandates on thinking
                    // blocks; synthesizing one would be rejected upstream. Drop it
                    // — thinking is only valid when produced by a real Anthropic
                    // upstream (signed) on the response side.
                    let _ = reasoning;
                }

                for tool_call in message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let arguments = tool_call
                        .get("function")
                        .and_then(|value| value.get("arguments"))
                        .and_then(Value::as_str)
                        .map(parse_tool_input_object)
                        .unwrap_or_else(|| json!({}));
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": json_string_or(tool_call.get("id"), "tool_call"),
                        "name": json_string_or(tool_call.get("function").and_then(|value| value.get("name")), "tool"),
                        "input": arguments
                    }));
                }

                if !blocks.is_empty() {
                    messages.push(json!({
                        "role": "assistant",
                        "content": blocks
                    }));
                }
            }
            _ => {
                let mut blocks = Vec::<Value>::new();
                if let Some(parts) = message.get("content").and_then(Value::as_array) {
                    for part in parts {
                        if let Some(block) = openai_chat_content_part_to_anthropic_block(part) {
                            blocks.push(block);
                        }
                    }
                }
                if blocks.is_empty() {
                    let text = message.get("content").map(extract_text).unwrap_or_default();
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                messages.push(json!({
                    "role": "user",
                    "content": blocks
                }));
            }
        }
    }

    let mut result = Map::new();
    if !system_parts.is_empty() {
        result.insert(
            "system".to_string(),
            Value::String(system_parts.join("\n\n")),
        );
    }
    result.insert(
        "messages".to_string(),
        Value::Array(merge_adjacent_anthropic_messages(messages)),
    );
    // Anthropic mandates `max_tokens`; OpenAI clients commonly omit it (the SDK
    // defaults to not sending). Inject a gateway default when the source carried
    // no max_* field, else the upstream rejects with 400 "max_tokens: required".
    let max_tokens = body
        .get("max_output_tokens")
        .cloned()
        .or_else(|| body.get("max_completion_tokens").cloned())
        .or_else(|| body.get("max_tokens").cloned())
        .unwrap_or_else(|| Value::from(4096));
    let max_tokens_limit = max_tokens.as_i64();
    result.insert("max_tokens".to_string(), max_tokens);
    if let Some(temperature) = body.get("temperature").cloned() {
        result.insert("temperature".to_string(), temperature);
    }
    if let Some(stream) = body.get("stream").cloned() {
        result.insert("stream".to_string(), stream);
    }
    if let Some(thinking) = openai_request_to_anthropic_thinking(body, max_tokens_limit) {
        result.insert("thinking".to_string(), thinking);
    }
    if let Some(metadata) = body.get("metadata").cloned() {
        result.insert("metadata".to_string(), metadata);
    }
    if let Some(tools) = openai_tools_to_anthropic(body.get("tools")) {
        result.insert("tools".to_string(), tools);
    }
    if let Some(tool_choice) = openai_tool_choice_to_anthropic(
        body.get("tool_choice"),
        body.get("parallel_tool_calls"),
        body.get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty()),
    ) {
        result.insert("tool_choice".to_string(), tool_choice);
    }
    if let Some(stop_sequences) = body.get("stop").cloned() {
        result.insert("stop_sequences".to_string(), stop_sequences);
    }
    Value::Object(result)
}

pub fn openai_responses_request_to_anthropic(body: &Value) -> Value {
    let mut system_parts = Vec::new();
    let mut messages = Vec::<Value>::new();

    // The Responses API accepts a bare string as `input` in addition to the
    // item array form; clients rely on it for single-turn prompts.
    if let Some(Value::String(text)) = body.get("input") {
        if !text.trim().is_empty() {
            messages.push(json!({
                "role": "user",
                "content": [{ "type": "text", "text": text }]
            }));
        }
    }

    for item in body
        .get("input")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(text) = item.as_str() {
            messages.push(json!({
                "role": "user",
                "content": [{ "type": "text", "text": text }]
            }));
            continue;
        }

        if item.get("type").and_then(Value::as_str) == Some("function_call_output") {
            messages.push(json!({
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": json_string_or(item.get("call_id"), "tool_result"),
                    "content": openai_function_output_to_anthropic_tool_result_content(item.get("output"))
                }]
            }));
            continue;
        }

        if item.get("type").and_then(Value::as_str) == Some("function_call") {
            let arguments = item
                .get("arguments")
                .and_then(Value::as_str)
                .map(parse_tool_input_object)
                .unwrap_or_else(|| json!({}));
            messages.push(json!({
                "role": "assistant",
                "content": [{
                    "type": "tool_use",
                    "id": json_string_or(item.get("call_id").or_else(|| item.get("id")), "tool_call"),
                    "name": json_string_or(item.get("name"), "tool"),
                    "input": arguments
                }]
            }));
            continue;
        }

        // OpenAI Responses `reasoning` items carry thinking text without the
        // cryptographic `signature` Anthropic mandates on thinking blocks, so
        // they can't be synthesized. Drop them from request history; thinking is
        // only valid when produced by a real Anthropic upstream (signed).
        if item.get("type").and_then(Value::as_str) == Some("reasoning") {
            continue;
        }

        let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
        if matches!(role, "system" | "developer") {
            let text = item.get("content").map(extract_text).unwrap_or_default();
            if !text.trim().is_empty() {
                system_parts.push(text);
            }
            continue;
        }

        if role == "assistant" {
            let mut blocks = Vec::<Value>::new();
            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                for part in parts {
                    if let Some(block) = openai_response_content_part_to_anthropic_block(part) {
                        blocks.push(block);
                    }
                }
            } else {
                let text = item.get("content").map(extract_text).unwrap_or_default();
                if !text.trim().is_empty() {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
            }
            if let Some(reasoning) = item.get("reasoning_content").and_then(Value::as_str) {
                // No `signature` can be synthesized; see the `reasoning` item
                // handling above. Drop reasoning from history.
                let _ = reasoning;
            }
            for tool_call in item
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let arguments = tool_call
                    .get("function")
                    .and_then(|value| value.get("arguments"))
                    .and_then(Value::as_str)
                    .map(parse_tool_input_object)
                    .unwrap_or_else(|| json!({}));
                blocks.push(json!({
                    "type": "tool_use",
                    "id": json_string_or(tool_call.get("id"), "tool_call"),
                    "name": json_string_or(tool_call.get("function").and_then(|value| value.get("name")), "tool"),
                    "input": arguments
                }));
            }
            if !blocks.is_empty() {
                messages.push(json!({
                    "role": "assistant",
                    "content": blocks
                }));
            }
            continue;
        }

        let mut blocks = Vec::<Value>::new();
        if let Some(parts) = item.get("content").and_then(Value::as_array) {
            for part in parts {
                if let Some(block) = openai_response_content_part_to_anthropic_block(part) {
                    blocks.push(block);
                }
            }
        }
        if blocks.is_empty() {
            blocks.push(json!({
                "type": "text",
                "text": item.get("content").map(extract_text).unwrap_or_default()
            }));
        }
        messages.push(json!({
            "role": "user",
            "content": blocks
        }));
    }

    if let Some(instructions) = body.get("instructions") {
        let text = extract_text(instructions);
        if !text.trim().is_empty() {
            system_parts.push(text);
        }
    }

    let mut result = Map::new();
    if !system_parts.is_empty() {
        result.insert(
            "system".to_string(),
            Value::String(system_parts.join("\n\n")),
        );
    }
    result.insert(
        "messages".to_string(),
        Value::Array(merge_adjacent_anthropic_messages(messages)),
    );
    // Anthropic mandates `max_tokens`; OpenAI clients commonly omit it (the SDK
    // defaults to not sending). Inject a gateway default when the source carried
    // no max_* field, else the upstream rejects with 400 "max_tokens: required".
    let max_tokens = body
        .get("max_output_tokens")
        .cloned()
        .or_else(|| body.get("max_completion_tokens").cloned())
        .or_else(|| body.get("max_tokens").cloned())
        .unwrap_or_else(|| Value::from(4096));
    let max_tokens_limit = max_tokens.as_i64();
    result.insert("max_tokens".to_string(), max_tokens);
    if let Some(temperature) = body.get("temperature").cloned() {
        result.insert("temperature".to_string(), temperature);
    }
    if let Some(stream) = body.get("stream").cloned() {
        result.insert("stream".to_string(), stream);
    }
    if let Some(thinking) = openai_request_to_anthropic_thinking(body, max_tokens_limit) {
        result.insert("thinking".to_string(), thinking);
    }
    if let Some(metadata) = body.get("metadata").cloned() {
        result.insert("metadata".to_string(), metadata);
    }
    if let Some(tools) = openai_tools_to_anthropic(body.get("tools")) {
        result.insert("tools".to_string(), tools);
    }
    if let Some(tool_choice) = openai_tool_choice_to_anthropic(
        body.get("tool_choice"),
        body.get("parallel_tool_calls"),
        body.get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty()),
    ) {
        result.insert("tool_choice".to_string(), tool_choice);
    }
    if let Some(stop_sequences) = body.get("stop").cloned() {
        result.insert("stop_sequences".to_string(), stop_sequences);
    }
    Value::Object(result)
}

/// Options for the Anthropic → OpenAI Responses request converter. Native
/// Responses upstreams understand `include`/`store`; OpenAI-compatible
/// providers may reject unknown fields, so the server only enables these for
/// `openai-responses` providers.
#[derive(Debug, Clone, Default)]
pub struct OpenAiResponsesRequestOptions {
    pub reasoning_context: Option<ReasoningSignatureContext>,
    pub include_encrypted_reasoning: bool,
    pub store: Option<bool>,
    /// Place the Anthropic `system` prompt at the start of `input` as a
    /// `developer` message instead of top-level `instructions`.
    ///
    /// GPT-6.2+ charges top-level `instructions` as uncached input even when
    /// the rest of the prefix hits the cache; instructions inside `input` keep
    /// the prompt-cache prefix intact. Only callers that confirmed official
    /// OpenAI targets with this behavior should enable it.
    pub system_as_developer_message: bool,
}

pub fn anthropic_request_to_openai_response(body: &Value) -> Value {
    anthropic_request_to_openai_response_with_options(
        body,
        &OpenAiResponsesRequestOptions::default(),
    )
}

pub fn anthropic_request_to_openai_response_with_options(
    body: &Value,
    options: &OpenAiResponsesRequestOptions,
) -> Value {
    let mut input = Vec::<Value>::new();
    let mut saw_reasoning_history = false;

    for message in body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user");
        let content_blocks = anthropic_message_content_blocks(message, role);

        match role {
            "user" => {
                let mut pending_content_parts = Vec::<Value>::new();
                // Tool-result attachments are emitted after all function-call
                // outputs so an image never lands between two outputs of the
                // same tool-call batch.
                let mut tool_result_attachments = Vec::<Value>::new();
                let flush_user_message =
                    |input: &mut Vec<Value>, content_parts: &mut Vec<Value>| {
                        if content_parts.is_empty() {
                            return;
                        }
                        input.push(json!({
                            "type": "message",
                            "role": "user",
                            "content": content_parts.drain(..).collect::<Vec<_>>()
                        }));
                    };

                for block in &content_blocks {
                    match block.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" | "input_text" | "image" | "document" => {
                            if let Some(part) =
                                anthropic_block_to_openai_response_content_part(block)
                            {
                                pending_content_parts.push(part);
                            }
                        }
                        "tool_result" => {
                            flush_user_message(&mut input, &mut pending_content_parts);
                            let (mut text, attachments) = anthropic_tool_result_parts(
                                block.get("content"),
                                anthropic_block_to_openai_response_content_part,
                            );
                            if text.trim().is_empty() && !attachments.is_empty() {
                                text = ATTACHMENT_ONLY_TOOL_TEXT.to_string();
                            }
                            input.push(json!({
                                "type": "function_call_output",
                                "call_id": json_string_or(block.get("tool_use_id"), "tool_result"),
                                "output": text
                            }));
                            tool_result_attachments.extend(attachments);
                        }
                        _ => {}
                    }
                }

                pending_content_parts.extend(tool_result_attachments);
                if content_blocks.is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": []
                    }));
                } else {
                    flush_user_message(&mut input, &mut pending_content_parts);
                }
            }
            "assistant" => {
                let mut pending_text_parts = Vec::new();
                let flush_assistant_text =
                    |input: &mut Vec<Value>, text_parts: &mut Vec<String>| {
                        if text_parts.is_empty() {
                            return;
                        }
                        let content = text_parts
                            .drain(..)
                            .map(|text| {
                                json!({
                                    "type": "output_text",
                                    "text": text
                                })
                            })
                            .collect::<Vec<_>>();
                        input.push(json!({
                            "type": "message",
                            "role": "assistant",
                            "content": content
                        }));
                    };

                for block in &content_blocks {
                    match block.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" | "output_text" => {
                            let text = extract_text(block);
                            if !text.is_empty() {
                                pending_text_parts.push(text);
                            }
                        }
                        "thinking" | "redacted_thinking" => {
                            flush_assistant_text(&mut input, &mut pending_text_parts);
                            saw_reasoning_history = true;
                            // Only a gateway signature carries the original
                            // Responses reasoning item. Unsigned thinking came
                            // from an Anthropic upstream and has no replayable
                            // `encrypted_content`; inventing an id here makes
                            // strict Responses upstreams reject the next turn.
                            if let Some(reasoning_item) = reasoning_item_from_anthropic_block(
                                block,
                                options.reasoning_context.as_ref(),
                            ) {
                                input.push(reasoning_item);
                            }
                        }
                        "tool_use" => {
                            flush_assistant_text(&mut input, &mut pending_text_parts);
                            let arguments =
                                serde_json::to_string(block.get("input").unwrap_or(&json!({})))
                                    .unwrap_or_else(|_| "{}".to_string());
                            // Only `call_id` is required on a replayed
                            // `function_call` input item; `id` is optional. The
                            // Anthropic block carries a single id, so replay it
                            // as `call_id` and leave `id` out instead of
                            // fabricating a second alias (see
                            // `openai_responses_response_to_anthropic`, which
                            // treats `call_id` as canonical).
                            input.push(json!({
                                "type": "function_call",
                                "call_id": json_string_or(block.get("id"), "call"),
                                "name": json_string_or(block.get("name"), "tool"),
                                "arguments": arguments
                            }));
                        }
                        _ => {}
                    }
                }

                if content_blocks.is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": []
                    }));
                } else {
                    flush_assistant_text(&mut input, &mut pending_text_parts);
                }
            }
            _ => {}
        }
    }

    let mut result = Map::new();
    if let Some(system) = body.get("system") {
        let text = extract_text(system);
        if !text.trim().is_empty() {
            if options.system_as_developer_message {
                // Keep the system prompt as the very first input item so it
                // stays inside the cacheable prefix. Never duplicate it into
                // top-level `instructions`.
                input.insert(
                    0,
                    json!({
                        "type": "message",
                        "role": "developer",
                        "content": [{ "type": "input_text", "text": text }]
                    }),
                );
            } else {
                result.insert("instructions".to_string(), Value::String(text));
            }
        }
    }
    result.insert("input".to_string(), Value::Array(input));
    if let Some(max_tokens) = body.get("max_tokens").cloned() {
        result.insert("max_output_tokens".to_string(), max_tokens);
    }
    if let Some(reasoning) = anthropic_thinking_to_openai_reasoning(body) {
        result.insert("reasoning".to_string(), reasoning);
    }
    if let Some(temperature) = body.get("temperature").cloned() {
        result.insert("temperature".to_string(), temperature);
    }
    if let Some(stream) = body.get("stream").cloned() {
        result.insert("stream".to_string(), stream);
    }
    if let Some(metadata) = body.get("metadata").cloned() {
        result.insert("metadata".to_string(), metadata);
    }
    normalize_openai_metadata(&mut result);
    let openai_tools = anthropic_tools_to_openai_responses(body.get("tools"));
    if let Some(tool_choice) = anthropic_tool_choice_to_openai(
        body.get("tools"),
        openai_tools.as_ref(),
        body.get("tool_choice"),
        OpenAiToolWireFormat::Responses,
    ) {
        result.insert("tool_choice".to_string(), tool_choice);
    }
    if let Some(tools) = openai_tools {
        result.insert("tools".to_string(), tools);
    }
    if let Some(parallel_tool_calls) = anthropic_parallel_tool_calls(body.get("tool_choice")) {
        result.insert("parallel_tool_calls".to_string(), parallel_tool_calls);
    }
    if options.include_encrypted_reasoning
        && (result.contains_key("reasoning") || saw_reasoning_history)
    {
        append_include_encrypted_reasoning(&mut result);
    }
    if let Some(store) = options.store {
        if !result.contains_key("store") {
            result.insert("store".to_string(), Value::Bool(store));
        }
    }
    Value::Object(result)
}

fn map_openai_finish_to_anthropic(reason: Option<&str>) -> Option<&'static str> {
    match reason {
        Some("stop") => Some("end_turn"),
        Some("tool_calls") => Some("tool_use"),
        Some("length")
        | Some("max_tokens")
        | Some("max_output_tokens")
        | Some("context_length_exceeded")
        | Some("context_window_exceeded")
        | Some("model_context_window_exceeded") => Some("max_tokens"),
        Some("content_filter") => Some("refusal"),
        _ => None,
    }
}

fn infer_openai_chat_stop_reason(choice: &Value, message: &Value) -> &'static str {
    let mapped =
        map_openai_finish_to_anthropic(choice.get("finish_reason").and_then(Value::as_str));
    let has_tool_calls = message
        .get("tool_calls")
        .and_then(Value::as_array)
        .is_some_and(|tool_calls| !tool_calls.is_empty())
        || message.get("function_call").is_some();
    let has_refusal = message
        .get("refusal")
        .map(extract_text)
        .is_some_and(|text| !text.trim().is_empty());

    match mapped {
        Some(reason @ ("max_tokens" | "refusal")) => reason,
        _ if has_refusal => "refusal",
        _ if has_tool_calls => "tool_use",
        Some(reason) => reason,
        None => "end_turn",
    }
}

fn map_anthropic_stop_to_openai_chat(reason: Option<&str>) -> Option<&'static str> {
    match reason {
        Some("tool_use") => Some("tool_calls"),
        Some("max_tokens") => Some("length"),
        Some("refusal") => Some("content_filter"),
        Some("stop_sequence") | Some("end_turn") | Some("stop") => Some("stop"),
        _ => None,
    }
}

fn map_anthropic_stop_to_openai_status(reason: Option<&str>) -> &'static str {
    // Tool calls are ordinary Responses output; `requires_action` is an
    // Assistants Run state. Only a token-limit stop marks the response
    // incomplete.
    match reason {
        Some("max_tokens") => "incomplete",
        _ => "completed",
    }
}

fn openai_response_indicates_context_limit(body: &Value) -> bool {
    let matches_context_limit = |value: Option<&str>| {
        matches!(
            value,
            Some(
                "length"
                    | "max_tokens"
                    | "max_output_tokens"
                    | "context_length_exceeded"
                    | "context_window_exceeded"
                    | "model_context_window_exceeded"
            )
        )
    };

    matches_context_limit(body.get("status").and_then(Value::as_str))
        || matches_context_limit(body.get("stop_reason").and_then(Value::as_str))
        || matches_context_limit(
            body.get("incomplete_details")
                .and_then(|details| details.get("reason"))
                .and_then(Value::as_str),
        )
        || matches_context_limit(
            body.get("error")
                .and_then(|error| error.get("code").or_else(|| error.get("type")))
                .and_then(Value::as_str),
        )
}

pub fn openai_chat_response_to_anthropic(body: &Value, model: &str) -> Value {
    let choice = body
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let message = choice
        .get("message")
        .cloned()
        .or_else(|| choice.get("delta").cloned())
        .unwrap_or_else(|| json!({}));

    let mut content = Vec::<Value>::new();
    let mut reasoning = Vec::<String>::new();
    if let Some(parts) = message.get("content").and_then(Value::as_array) {
        for part in parts {
            if let Some(block) = openai_chat_content_part_to_anthropic_block(part) {
                content.push(block);
            }
        }
    } else {
        let text = message
            .get("content")
            .map(extract_text)
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_default();
        if !text.trim().is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
    }
    // Refusal is a separate field in Chat Completions; append it once (it is
    // not part of `content`).
    if let Some(refusal) = message.get("refusal").map(extract_text) {
        if !refusal.trim().is_empty() {
            content.push(json!({ "type": "text", "text": refusal }));
        }
    }
    let reasoning_text = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str);
    if let Some(reasoning_content) = reasoning_text {
        if !reasoning_content.trim().is_empty() {
            reasoning.push(reasoning_content.to_string());
        }
    }
    // Deprecated single-function shape still used by some compatible
    // providers; `tool_calls` supersedes it.
    if let Some(function_call) = message.get("function_call") {
        let arguments = function_call
            .get("arguments")
            .and_then(Value::as_str)
            .map(parse_tool_input_object)
            .unwrap_or_else(|| json!({}));
        content.push(json!({
            "type": "tool_use",
            "id": json_string_or(function_call.get("id"), "tool"),
            "name": json_string_or(function_call.get("name"), "tool"),
            "input": arguments
        }));
    }
    for tool_call in message
        .get("tool_calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let arguments = tool_call
            .get("function")
            .and_then(|value| value.get("arguments"))
            .and_then(Value::as_str)
            .map(parse_tool_input_object)
            .unwrap_or_else(|| json!({}));
        content.push(json!({
            "type": "tool_use",
            "id": json_string_or(tool_call.get("id"), "tool"),
            "name": json_string_or(tool_call.get("function").and_then(|value| value.get("name")), "tool"),
            "input": arguments
        }));
    }
    if !reasoning.is_empty() {
        content.insert(
            0,
            json!({
                "type": "thinking",
                "thinking": reasoning.join("\n")
            }),
        );
    }

    let usage = body.get("usage").cloned().unwrap_or_else(|| json!({}));
    let metadata = body.get("metadata").cloned().unwrap_or_else(|| json!({}));
    let (cache_read_tokens, cache_creation_tokens, _) = openai_cache_usage(&usage);
    let anthropic_input_tokens = anthropic_input_tokens_from_openai_usage(&usage);
    let mut anthropic_usage = Map::new();
    anthropic_usage.insert(
        "input_tokens".to_string(),
        Value::from(anthropic_input_tokens),
    );
    anthropic_usage.insert(
        "output_tokens".to_string(),
        Value::from(
            usage
                .get("completion_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        ),
    );
    if let Some(value) = cache_read_tokens {
        anthropic_usage.insert("cache_read_input_tokens".to_string(), Value::from(value));
    }
    if let Some(value) = cache_creation_tokens {
        anthropic_usage.insert(
            "cache_creation_input_tokens".to_string(),
            Value::from(value),
        );
    }

    json!({
        "id": body.get("id").and_then(Value::as_str).map(|id| id.replace("chatcmpl", "msg")).unwrap_or_else(|| "msg_generated".to_string()),
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": infer_openai_chat_stop_reason(&choice, &message),
        "stop_sequence": Value::Null,
        "usage": anthropic_usage,
        "metadata": metadata
    })
}

pub fn openai_responses_response_to_anthropic(body: &Value, model: &str) -> Value {
    openai_responses_response_to_anthropic_with_context(body, model, None)
}

pub fn openai_responses_response_to_anthropic_with_context(
    body: &Value,
    model: &str,
    reasoning_context: Option<&ReasoningSignatureContext>,
) -> Value {
    let mut content = Vec::<Value>::new();
    let mut saw_refusal = false;
    let mut saw_tool_use = false;
    let mut saw_reasoning_block = false;

    if let Some(output) = body.get("output").and_then(Value::as_array) {
        for item in output {
            // A `reasoning` item's content array holds reasoning parts, not
            // assistant output parts. Keep the whole item so its
            // `encrypted_content` still reaches signature encoding.
            let blocks = if item.get("type").and_then(Value::as_str) == Some("reasoning") {
                vec![item.clone()]
            } else {
                item.get("content")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_else(|| vec![item.clone()])
            };
            for block in blocks {
                let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
                match block_type {
                    "output_text" | "text" | "refusal" => {
                        let text = extract_text(&block);
                        if !text.trim().is_empty() {
                            if block_type == "refusal" {
                                saw_refusal = true;
                            }
                            content.push(json!({ "type": "text", "text": text }));
                        }
                    }
                    "tool_use" | "function_call" => {
                        saw_tool_use = true;
                        let input = if let Some(input) = block.get("input").cloned() {
                            normalize_tool_input_object(input)
                        } else {
                            block
                                .get("arguments")
                                .and_then(Value::as_str)
                                .map(parse_tool_input_object)
                                .unwrap_or_else(|| json!({}))
                        };
                        content.push(json!({
                            "type": "tool_use",
                            // `call_id` is the id tool results reference, so it
                            // is the canonical Anthropic `tool_use.id`. The
                            // upstream `id` (`fc_*`) is a different alias and
                            // must not shadow it, or the following
                            // `function_call_output.call_id` stops matching.
                            "id": json_string_or(block.get("call_id").or_else(|| block.get("id")), "tool"),
                            "name": json_string_or(block.get("name"), "tool"),
                            "input": input
                        }));
                    }
                    "input_image" | "input_file" => {
                        if let Some(content_block) =
                            openai_response_content_part_to_anthropic_block(&block)
                        {
                            content.push(content_block);
                        }
                    }
                    "image_url" | "file" => {
                        if let Some(content_block) =
                            openai_chat_content_part_to_anthropic_block(&block)
                        {
                            content.push(content_block);
                        }
                    }
                    "reasoning" => {
                        let text = openai_reasoning_text(&block).unwrap_or_default();
                        let signature =
                            encode_openai_reasoning_signature(&block, reasoning_context);
                        if let Some(signature) = signature {
                            saw_reasoning_block = true;
                            if text.trim().is_empty() {
                                // Anthropic's redacted block is the canonical
                                // way to preserve opaque reasoning state.
                                content.push(json!({
                                    "type": "redacted_thinking",
                                    "data": signature
                                }));
                            } else {
                                content.push(json!({
                                    "type": "thinking",
                                    "thinking": text,
                                    "signature": signature
                                }));
                            }
                        } else if !text.trim().is_empty() {
                            saw_reasoning_block = true;
                            content.push(json!({
                                "type": "thinking",
                                "thinking": text
                            }));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if content.is_empty() {
        let text = body
            .get("output_text")
            .map(extract_text)
            .or_else(|| body.get("response").map(extract_text))
            .unwrap_or_default();
        if !text.trim().is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
    }
    if !saw_reasoning_block {
        if let Some(reasoning_content) = body.get("reasoning_content").and_then(Value::as_str) {
            if !reasoning_content.trim().is_empty() {
                content.insert(
                    0,
                    json!({
                        "type": "thinking",
                        "thinking": reasoning_content
                    }),
                );
            }
        }
    }

    let usage = body.get("usage").cloned().unwrap_or_else(|| json!({}));
    let metadata = body.get("metadata").cloned().unwrap_or_else(|| json!({}));
    let status = body.get("status").and_then(Value::as_str);
    let stop_reason = if saw_refusal {
        Some("refusal")
    } else if saw_tool_use {
        Some("tool_use")
    } else if openai_response_indicates_context_limit(body) {
        Some("max_tokens")
    } else {
        match status {
            Some("requires_action") => Some("tool_use"),
            Some("incomplete") => Some("max_tokens"),
            _ => Some("end_turn"),
        }
    };

    let (cache_read_tokens, cache_creation_tokens, _) = openai_cache_usage(&usage);
    let anthropic_input_tokens = anthropic_input_tokens_from_openai_usage(&usage);
    let mut anthropic_usage = Map::new();
    anthropic_usage.insert(
        "input_tokens".to_string(),
        Value::from(anthropic_input_tokens),
    );
    anthropic_usage.insert(
        "output_tokens".to_string(),
        Value::from(
            usage
                .get("output_tokens")
                .or_else(|| usage.get("completion_tokens"))
                .and_then(Value::as_i64)
                .unwrap_or(0),
        ),
    );
    if let Some(value) = cache_read_tokens {
        anthropic_usage.insert("cache_read_input_tokens".to_string(), Value::from(value));
    }
    if let Some(value) = cache_creation_tokens {
        anthropic_usage.insert(
            "cache_creation_input_tokens".to_string(),
            Value::from(value),
        );
    }

    json!({
        "id": body.get("id").and_then(Value::as_str).map(|id| id.replace("resp_", "msg_")).unwrap_or_else(|| "msg_generated".to_string()),
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": anthropic_usage,
        "metadata": metadata
    })
}

pub fn anthropic_response_to_openai_chat(body: &Value, model: &str) -> Value {
    let mut content = String::new();
    let mut reasoning_content = Vec::<String>::new();
    let mut tool_calls = Vec::<Value>::new();
    for block in body
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match block.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                let text = extract_text(block);
                if !text.is_empty() {
                    if !content.is_empty() {
                        content.push('\n');
                    }
                    content.push_str(&text);
                }
            }
            "thinking" | "redacted_thinking" => {
                if let Some(text) = anthropic_reasoning_text(block) {
                    reasoning_content.push(text);
                }
            }
            "tool_use" => {
                tool_calls.push(json!({
                    "id": json_string_or(block.get("id"), "call"),
                    "type": "function",
                    "function": {
                        "name": json_string_or(block.get("name"), "tool"),
                        "arguments": serde_json::to_string(block.get("input").unwrap_or(&json!({}))).unwrap_or_else(|_| "{}".to_string())
                    }
                }));
            }
            _ => {}
        }
    }

    let usage = body.get("usage").cloned().unwrap_or_else(|| json!({}));
    let mut message = Map::new();
    message.insert("role".to_string(), Value::String("assistant".to_string()));
    if content.is_empty() && !tool_calls.is_empty() {
        message.insert("content".to_string(), Value::Null);
    } else {
        message.insert("content".to_string(), Value::String(content));
    }
    if !tool_calls.is_empty() {
        message.insert("tool_calls".to_string(), Value::Array(tool_calls));
    }
    if !reasoning_content.is_empty() {
        message.insert(
            "reasoning_content".to_string(),
            Value::String(reasoning_content.join("\n")),
        );
    }

    let (_, cache_read_tokens, _, total_input_tokens) = anthropic_cache_usage(&usage);
    let cached_tokens = cache_read_tokens;
    let mut usage_value = json!({
        "prompt_tokens": total_input_tokens,
        "completion_tokens": usage.get("output_tokens").and_then(Value::as_i64).unwrap_or(0),
        "total_tokens": total_input_tokens + usage.get("output_tokens").and_then(Value::as_i64).unwrap_or(0),
        "cached_tokens": if cached_tokens > 0 { Some(cached_tokens) } else { None }
    });
    if cached_tokens > 0 {
        // Standard OpenAI clients read prompt-cache hits from
        // `prompt_tokens_details`; keep the flat field for older consumers.
        usage_value["prompt_tokens_details"] = json!({ "cached_tokens": cached_tokens });
    }

    json!({
        "id": body.get("id").and_then(Value::as_str).map(|id| id.replace("msg_", "chatcmpl_")).unwrap_or_else(|| "chatcmpl_generated".to_string()),
        "object": "chat.completion",
        "created": chrono::Utc::now().timestamp(),
        "model": model,
        "choices": [{
            "index": 0,
            "finish_reason": map_anthropic_stop_to_openai_chat(body.get("stop_reason").and_then(Value::as_str)),
            "message": Value::Object(message)
        }],
        "usage": usage_value
    })
}

pub fn anthropic_response_to_openai_response(body: &Value, model: &str) -> Value {
    let mut output = Vec::<Value>::new();
    let mut output_text = String::new();
    let mut reasoning_content = String::new();
    let response_item_id = body
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("msg_cc_gw")
        .to_string();
    let mut text_item_count = 0usize;
    for (block_index, block) in body
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        match block.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                let text = extract_text(block);
                if text.is_empty() {
                    continue;
                }
                // Keep one Responses message item per Anthropic text block and
                // preserve the upstream block order; merging blocks here made
                // the non-stream shape diverge from the streamed one.
                let item_id = if text_item_count == 0 {
                    response_item_id.clone()
                } else {
                    format!("{response_item_id}_text{block_index}")
                };
                text_item_count += 1;
                output.push(json!({
                    "id": item_id,
                    "type": "message",
                    "status": "completed",
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": text,
                        "annotations": []
                    }]
                }));
                output_text.push_str(&text);
            }
            "thinking" | "redacted_thinking" => {
                if let Some(reasoning_item) = reasoning_item_from_anthropic_block(block, None) {
                    // Round-tripping a signature produced by this gateway: put
                    // the original reasoning item back verbatim.
                    output.push(reasoning_item);
                } else if let Some(item) =
                    openai_reasoning_item_from_anthropic_block(block, block_index)
                {
                    output.push(item);
                }
                if let Some(text) = anthropic_reasoning_text(block) {
                    reasoning_content.push_str(&text);
                }
            }
            "tool_use" => {
                let arguments = serde_json::to_string(block.get("input").unwrap_or(&json!({})))
                    .unwrap_or_else(|_| "{}".to_string());
                let call_id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("call")
                    .to_string();
                // Responses models emit each function call as its own output
                // item; nesting it inside a message's content hides it from
                // standard clients. Anthropic exposes one id, so it is both
                // the item `id` and the `call_id` (the association clients
                // reference); no separate `fc_*` id exists to preserve.
                output.push(json!({
                    "id": call_id,
                    "type": "function_call",
                    "status": "completed",
                    "call_id": call_id,
                    "name": json_string_or(block.get("name"), "tool"),
                    "arguments": arguments
                }));
            }
            _ => {}
        }
    }

    let usage = body.get("usage").cloned().unwrap_or_else(|| json!({}));
    let (_, cache_read_tokens, _, total_input_tokens) = anthropic_cache_usage(&usage);
    let cached_tokens = cache_read_tokens;
    let stop_reason = body.get("stop_reason").and_then(Value::as_str);
    let status = map_anthropic_stop_to_openai_status(stop_reason);
    let mut usage_value = json!({
        "input_tokens": total_input_tokens,
        "output_tokens": usage.get("output_tokens").and_then(Value::as_i64).unwrap_or(0),
        "total_tokens": total_input_tokens + usage.get("output_tokens").and_then(Value::as_i64).unwrap_or(0),
        "prompt_tokens": total_input_tokens,
        "completion_tokens": usage.get("output_tokens").and_then(Value::as_i64).unwrap_or(0),
        "cached_tokens": if cached_tokens > 0 { Some(cached_tokens) } else { None }
    });
    if cached_tokens > 0 {
        // Standard Responses clients read cache hits from
        // `input_tokens_details`; keep the flat field for older consumers.
        usage_value["input_tokens_details"] = json!({ "cached_tokens": cached_tokens });
    }

    json!({
        "id": body.get("id").and_then(Value::as_str).map(|id| id.replace("msg_", "resp_")).unwrap_or_else(|| "resp_generated".to_string()),
        "object": "response",
        "created_at": chrono::Utc::now().timestamp(),
        "model": model,
        "status": status,
        "incomplete_details": if status == "incomplete" {
            json!({ "reason": "max_output_tokens" })
        } else {
            Value::Null
        },
        "output": output,
        "response": {
            "id": body.get("id").and_then(Value::as_str).unwrap_or("resp_generated"),
            "type": "message",
            "role": "assistant",
            "content": body.get("content").cloned().unwrap_or_else(|| Value::Array(Vec::new()))
        },
        "output_text": output_text,
        "reasoning_content": if reasoning_content.is_empty() {
            Value::Null
        } else {
            Value::String(reasoning_content)
        },
        "usage": usage_value,
        "stop_reason": body.get("stop_reason").cloned().unwrap_or(Value::Null),
        "stop_sequence": body.get("stop_sequence").cloned().unwrap_or(Value::Null)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_request_to_openai_chat_drops_server_tools_and_keeps_valid_schemas() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{ "role": "user", "content": "search the web" }],
            "tools": [
                {
                    "type": "web_search_20250305",
                    "name": "web_search",
                    "max_uses": 8
                },
                {
                    "name": "lookup",
                    "description": "Look something up",
                    "input_schema": {
                        "type": "object",
                        "properties": { "q": { "type": "string" } },
                        "required": ["q"]
                    }
                },
                {
                    "name": "ping",
                    "input_schema": { "properties": {} }
                }
            ],
            "tool_choice": { "type": "tool", "name": "web_search" }
        }));

        let tools = converted["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["function"]["name"], "lookup");
        assert_eq!(tools[0]["function"]["description"], "Look something up");
        assert_eq!(tools[0]["function"]["parameters"]["type"], "object");
        assert_eq!(tools[1]["function"]["name"], "ping");
        assert_eq!(
            tools[1]["function"]["parameters"],
            json!({ "type": "object", "properties": {} })
        );
        for tool in tools {
            assert_eq!(tool["function"]["parameters"]["type"], "object");
        }
        // A forced choice referencing the dropped server tool degrades to auto.
        assert_eq!(converted["tool_choice"], json!("auto"));
    }

    #[test]
    fn anthropic_request_to_openai_chat_omits_tools_and_choice_when_only_server_tools() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{ "role": "user", "content": "search the web" }],
            "tools": [{ "type": "web_search_20250305", "name": "web_search" }],
            "tool_choice": { "type": "tool", "name": "web_search" }
        }));

        assert!(converted.get("tools").is_none());
        assert!(converted.get("tool_choice").is_none());

        // Same when the client only demanded "some" tool: an empty tool list
        // cannot satisfy "required", so the choice is dropped with the tools.
        let any_choice = anthropic_request_to_openai_chat(&json!({
            "messages": [{ "role": "user", "content": "search the web" }],
            "tools": [{ "type": "web_search_20250305", "name": "web_search" }],
            "tool_choice": { "type": "any" }
        }));
        assert!(any_choice.get("tool_choice").is_none());
    }

    #[test]
    fn anthropic_request_to_openai_response_also_drops_server_tools() {
        let converted = anthropic_request_to_openai_response(&json!({
            "messages": [{ "role": "user", "content": "search the web" }],
            "tools": [
                { "type": "web_search_20250305", "name": "web_search", "max_uses": 8 },
                { "name": "lookup", "input_schema": { "type": "object", "properties": {} } }
            ]
        }));

        let tools = converted["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["type"], json!("function"));
        assert_eq!(tools[0]["name"], json!("lookup"));
        assert_eq!(tools[0]["parameters"]["type"], json!("object"));
        assert!(tools[0].get("function").is_none());
    }

    #[test]
    fn anthropic_request_to_openai_response_flattens_function_tools() {
        let converted = anthropic_request_to_openai_response(&json!({
            "messages": [{ "role": "user", "content": "hello" }],
            "tools": [{
                "name": "lookup",
                "description": "Look up a value",
                "input_schema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"]
                }
            }],
            "tool_choice": { "type": "tool", "name": "lookup" }
        }));

        let tools = converted["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 1);
        // Responses function tools are flat; a nested `function` object is the
        // Chat Completions shape and makes the official API reject the request.
        assert_eq!(tools[0]["type"], json!("function"));
        assert_eq!(tools[0]["name"], json!("lookup"));
        assert_eq!(tools[0]["description"], json!("Look up a value"));
        assert_eq!(
            tools[0]["parameters"],
            json!({
                "type": "object",
                "properties": { "query": { "type": "string" } },
                "required": ["query"]
            })
        );
        // Anthropic schemas are arbitrary JSON Schema, so never claim strict.
        assert_eq!(tools[0]["strict"], json!(false));
        assert!(tools[0].get("function").is_none());

        assert_eq!(
            converted["tool_choice"],
            json!({ "type": "function", "name": "lookup" })
        );
    }

    #[test]
    fn anthropic_request_to_openai_response_defaults_missing_tool_schema() {
        let converted = anthropic_request_to_openai_response(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{ "name": "noop" }]
        }));

        assert_eq!(
            converted["tools"][0]["parameters"],
            json!({ "type": "object", "properties": {} })
        );
        assert_eq!(converted["tools"][0]["strict"], json!(false));
        assert!(converted["tools"][0].get("description").is_none());
    }

    #[test]
    fn anthropic_request_to_openai_chat_defaults_missing_tool_schema_to_object() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{ "name": "noop" }]
        }));

        assert_eq!(
            converted["tools"][0]["function"]["parameters"],
            json!({ "type": "object", "properties": {} })
        );
        assert!(
            converted["tools"][0]["function"]
                .get("description")
                .is_none()
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_preserves_metadata_and_tool_choice() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "system": "You are helpful.",
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }],
            "max_tokens": 256,
            "thinking": { "type": "enabled" },
            "tool_choice": { "type": "tool", "name": "lookup" },
            "metadata": { "user_id": "u-1" }
        }));

        assert_eq!(
            converted
                .get("max_completion_tokens")
                .and_then(Value::as_i64),
            Some(256)
        );
        assert!(converted.get("max_tokens").is_none());
        assert_eq!(
            converted.get("metadata"),
            Some(&json!({ "user_id": "u-1" }))
        );
        assert_eq!(
            converted.get("tool_choice"),
            Some(&json!({
                "type": "function",
                "function": { "name": "lookup" }
            }))
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_maps_required_tool_choice_without_downgrading() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }],
            "tool_choice": { "type": "any" }
        }));

        assert_eq!(converted.get("tool_choice"), Some(&json!("required")));
    }

    #[test]
    fn anthropic_request_to_openai_chat_sets_tool_result_name_from_tool_use_id() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{ "type": "text", "text": "done" }]
                }]
            }]
        }));

        assert_eq!(
            converted["messages"][0],
            json!({
                "role": "tool",
                "tool_call_id": "call_1",
                "name": "call_1",
                "content": "done"
            })
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_tool_result_image_becomes_user_attachment() {
        // A screenshot-only tool result must not be serialized into the tool
        // message as base64 text: the upstream would tokenize it as prompt
        // tokens and the client would compact immediately. The image travels
        // as a content part on the following user message instead.
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": "image/png",
                            "data": "QUJD"
                        }
                    }]
                }]
            }]
        }));

        assert_eq!(converted["messages"][0]["role"], json!("tool"));
        assert_eq!(converted["messages"][0]["content"], json!("[attachment]"));
        assert_eq!(converted["messages"][1]["role"], json!("user"));
        assert_eq!(
            converted["messages"][1]["content"][0]["type"],
            json!("image_url")
        );
        assert_eq!(
            converted["messages"][1]["content"][0]["image_url"]["url"],
            json!("data:image/png;base64,QUJD")
        );
        assert!(
            !converted["messages"][0]["content"]
                .as_str()
                .unwrap_or_default()
                .contains("QUJD"),
            "base64 payload leaked into tool text"
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_tool_result_keeps_text_and_image() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [
                        { "type": "text", "text": "screenshot attached" },
                        {
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": "image/png",
                                "data": "QUJD"
                            }
                        }
                    ]
                }]
            }]
        }));

        assert_eq!(
            converted["messages"][0]["content"],
            json!("screenshot attached")
        );
        assert_eq!(
            converted["messages"][1]["content"][0]["type"],
            json!("image_url")
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_tool_result_document_becomes_file_attachment() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{
                        "type": "document",
                        "title": "spec.pdf",
                        "source": {
                            "type": "base64",
                            "media_type": "application/pdf",
                            "data": "JVBERi0="
                        }
                    }]
                }]
            }]
        }));

        assert_eq!(converted["messages"][0]["content"], json!("[attachment]"));
        let part = &converted["messages"][1]["content"][0];
        assert_eq!(part["type"], json!("file"));
        assert_eq!(part["file"]["file_data"], json!("JVBERi0="));
        assert_eq!(part["file"]["filename"], json!("spec.pdf"));
    }

    #[test]
    fn anthropic_request_to_openai_response_tool_result_document_becomes_input_file() {
        let converted = anthropic_request_to_openai_response(&json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{
                        "type": "document",
                        "title": "spec.pdf",
                        "source": {
                            "type": "base64",
                            "media_type": "application/pdf",
                            "data": "JVBERi0="
                        }
                    }]
                }]
            }]
        }));

        assert_eq!(converted["input"][0]["output"], json!("[attachment]"));
        let part = &converted["input"][1]["content"][0];
        assert_eq!(part["type"], json!("input_file"));
        assert_eq!(part["file_data"], json!("JVBERi0="));
        assert_eq!(part["filename"], json!("spec.pdf"));
    }

    #[test]
    fn anthropic_request_to_openai_chat_tool_result_text_document_keeps_body() {
        // `source.type: "text"` documents have no chat/response content part;
        // keep the body as tool text instead of dropping it.
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{
                        "type": "document",
                        "source": {
                            "type": "text",
                            "media_type": "text/plain",
                            "data": "line one\nline two"
                        }
                    }]
                }]
            }]
        }));

        assert_eq!(
            converted["messages"][0]["content"],
            json!("line one\nline two")
        );
        assert_eq!(converted["messages"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn anthropic_request_to_openai_chat_tool_result_malformed_text_document_keeps_marker() {
        // A `text` document without `source.data` is malformed, but it must
        // still leave a marker rather than vanishing from the conversation.
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{
                        "type": "document",
                        "source": { "type": "text" }
                    }]
                }]
            }]
        }));

        assert_eq!(
            converted["messages"][0]["content"],
            json!("[document attachment omitted: text]")
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_tool_result_whitespace_text_is_not_stringified() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{ "type": "text", "text": "   " }]
                }]
            }]
        }));

        assert_eq!(converted["messages"][0]["content"], json!(""));
        assert!(
            !converted["messages"][0]["content"]
                .as_str()
                .unwrap_or_default()
                .contains("\"type\"")
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_multiple_tool_results_keep_order() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "call_1",
                        "content": [{ "type": "text", "text": "first" }]
                    },
                    {
                        "type": "tool_result",
                        "tool_use_id": "call_2",
                        "content": [{
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": "image/png",
                                "data": "QUJD"
                            }
                        }]
                    }
                ]
            }]
        }));

        let messages = converted["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["tool_call_id"], json!("call_1"));
        assert_eq!(messages[0]["content"], json!("first"));
        assert_eq!(messages[1]["tool_call_id"], json!("call_2"));
        assert_eq!(messages[1]["content"], json!("[attachment]"));
        assert_eq!(messages[2]["role"], json!("user"));
        assert_eq!(messages[2]["content"][0]["type"], json!("image_url"));
    }

    #[test]
    fn anthropic_request_to_openai_response_tool_result_image_becomes_user_attachment() {
        let converted = anthropic_request_to_openai_response(&json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call_1",
                    "content": [{
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": "image/png",
                            "data": "QUJD"
                        }
                    }]
                }]
            }]
        }));

        assert_eq!(converted["input"][0]["type"], json!("function_call_output"));
        assert_eq!(converted["input"][0]["output"], json!("[attachment]"));
        assert_eq!(converted["input"][1]["type"], json!("message"));
        assert_eq!(converted["input"][1]["role"], json!("user"));
        assert_eq!(
            converted["input"][1]["content"][0]["type"],
            json!("input_image")
        );
        assert_eq!(
            converted["input"][1]["content"][0]["image_url"],
            json!("data:image/png;base64,QUJD")
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_preserves_string_message_content() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [
                { "role": "user", "content": "run the command" },
                { "role": "assistant", "content": "I will run it" }
            ]
        }));

        assert_eq!(
            converted["messages"][0]["content"][0]["text"],
            json!("run the command")
        );
        assert_eq!(converted["messages"][1]["content"], json!("I will run it"));
    }

    #[test]
    fn anthropic_request_to_openai_response_preserves_string_message_content() {
        let converted = anthropic_request_to_openai_response(&json!({
            "messages": [
                { "role": "user", "content": "run the command" },
                { "role": "assistant", "content": "I will run it" }
            ]
        }));

        assert_eq!(
            converted["input"][0]["content"][0]["text"],
            json!("run the command")
        );
        assert_eq!(
            converted["input"][1]["content"][0]["text"],
            json!("I will run it")
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_maps_stop_sequences_to_stop() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }],
            "stop_sequences": ["END"]
        }));

        assert_eq!(converted.get("stop"), Some(&json!(["END"])));
        assert!(converted.get("stop_sequences").is_none());
    }

    #[test]
    fn anthropic_request_to_openai_chat_preserves_reasoning_and_multimodal_parts() {
        let converted = anthropic_request_to_openai_chat(&json!({
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "look" },
                        {
                            "type": "image",
                            "source": { "type": "url", "url": "https://example.com/cat.png" }
                        },
                        {
                            "type": "document",
                            "title": "spec.pdf",
                            "source": { "type": "url", "url": "https://example.com/spec.pdf" }
                        }
                    ]
                },
                {
                    "role": "assistant",
                    "content": [
                        { "type": "thinking", "thinking": "considering options" },
                        { "type": "text", "text": "done" }
                    ]
                }
            ]
        }));

        assert_eq!(
            converted["messages"][0]["content"][1]["type"].as_str(),
            Some("image_url")
        );
        assert_eq!(
            converted["messages"][0]["content"][2]["type"].as_str(),
            Some("file")
        );
        assert_eq!(
            converted["messages"][1]["reasoning_content"].as_str(),
            Some("considering options")
        );
    }

    #[test]
    fn anthropic_request_to_openai_chat_maps_thinking_to_reasoning_effort() {
        // `budget_tokens` selects a flat effort for Chat Completions.
        let budget = anthropic_request_to_openai_chat(&json!({
            "thinking": { "type": "enabled", "budget_tokens": 2048 },
            "messages": [{ "role": "user", "content": "hi" }]
        }));
        assert_eq!(budget["reasoning_effort"].as_str(), Some("medium"));

        // An explicit `output_config.effort` wins, including `none` so tool
        // calls can disable reasoning on models where the two are exclusive.
        let explicit = anthropic_request_to_openai_chat(&json!({
            "output_config": { "effort": "none" },
            "messages": [{ "role": "user", "content": "hi" }]
        }));
        assert_eq!(explicit["reasoning_effort"].as_str(), Some("none"));

        // An explicit disable wins over a global effort setting.
        let disabled = anthropic_request_to_openai_chat(&json!({
            "thinking": { "type": "disabled" },
            "output_config": { "effort": "high" },
            "messages": [{ "role": "user", "content": "hi" }]
        }));
        assert!(disabled.get("reasoning_effort").is_none());

        // No thinking request means no effort field; the upstream default
        // applies rather than the gateway inventing one.
        let absent = anthropic_request_to_openai_chat(&json!({
            "messages": [{ "role": "user", "content": "hi" }]
        }));
        assert!(absent.get("reasoning_effort").is_none());
    }

    #[test]
    fn gpt_5_chat_variant_is_not_treated_as_a_reasoning_model() {
        for protocol in [
            ProviderProtocol::OpenAiChatCompletions,
            ProviderProtocol::OpenAiResponses,
        ] {
            assert!(!openai_model_supports_reasoning_effort(
                "gpt-5-chat-latest",
                protocol
            ));
            assert!(openai_model_supports_reasoning_effort("gpt-5.2", protocol));
        }
    }

    #[test]
    fn cached_developer_instructions_apply_only_to_gpt_6_2_and_later() {
        for model in [
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.2-sol-2026-01",
            "openai/gpt-6.2-astra-2026-05",
            "gpt-6.3",
            "gpt-7",
        ] {
            assert!(
                openai_model_uses_cached_developer_instructions(model),
                "{model} should use cached developer instructions"
            );
        }
        for model in [
            "gpt-6.1-terra",
            "gpt-6-luna",
            "gpt-6",
            "gpt-5.2",
            "gpt-5.6",
            "o3",
            "qwen3-max",
        ] {
            assert!(
                !openai_model_uses_cached_developer_instructions(model),
                "{model} must keep the legacy instructions shape"
            );
        }
    }

    #[test]
    fn system_prompt_becomes_leading_developer_message_when_requested() {
        let converted = anthropic_request_to_openai_response_with_options(
            &json!({
                "system": "You are helpful.",
                "messages": [{ "role": "user", "content": "hello" }]
            }),
            &OpenAiResponsesRequestOptions {
                system_as_developer_message: true,
                ..Default::default()
            },
        );

        assert!(converted.get("instructions").is_none());
        assert_eq!(
            converted["input"][0],
            json!({
                "type": "message",
                "role": "developer",
                "content": [{ "type": "input_text", "text": "You are helpful." }]
            })
        );
        assert_eq!(converted["input"][1]["role"], json!("user"));
    }

    #[test]
    fn empty_system_prompt_does_not_create_a_developer_message() {
        let converted = anthropic_request_to_openai_response_with_options(
            &json!({
                "system": [{ "type": "text", "text": "   " }],
                "messages": [{ "role": "user", "content": "hello" }]
            }),
            &OpenAiResponsesRequestOptions {
                system_as_developer_message: true,
                ..Default::default()
            },
        );

        assert!(converted.get("instructions").is_none());
        assert_eq!(converted["input"].as_array().unwrap().len(), 1);
        assert_eq!(converted["input"][0]["role"], json!("user"));
    }

    #[test]
    fn openai_chat_request_to_anthropic_preserves_metadata() {
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [{ "role": "user", "content": "hello" }],
            "metadata": { "user_id": "u-2" }
        }));

        assert_eq!(
            converted.get("metadata"),
            Some(&json!({ "user_id": "u-2" }))
        );
    }

    #[test]
    fn openai_chat_request_to_anthropic_maps_tool_choice_and_parallel_flags() {
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [{ "role": "user", "content": "hello" }],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "lookup",
                    "parameters": { "type": "object" }
                }
            }],
            "tool_choice": {
                "type": "function",
                "function": { "name": "lookup" }
            },
            "parallel_tool_calls": false
        }));

        assert_eq!(
            converted.get("tool_choice"),
            Some(&json!({
                "type": "tool",
                "name": "lookup",
                "disable_parallel_tool_use": true
            }))
        );
    }

    #[test]
    fn openai_chat_request_to_anthropic_preserves_reasoning_and_multimodal_parts() {
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "look" },
                        {
                            "type": "image_url",
                            "image_url": { "url": "https://example.com/cat.png" }
                        },
                        {
                            "type": "file",
                            "file": {
                                "file_url": "https://example.com/spec.pdf",
                                "filename": "spec.pdf"
                            }
                        }
                    ]
                },
                {
                    "role": "assistant",
                    "content": "done",
                    "reasoning_content": "considering options"
                }
            ]
        }));

        assert_eq!(
            converted["messages"][0]["content"][1]["type"].as_str(),
            Some("image")
        );
        assert_eq!(
            converted["messages"][0]["content"][2]["type"].as_str(),
            Some("document")
        );
        // reasoning_content can't be carried into Anthropic history (thinking
        // blocks need a signature the OpenAI protocol can't synthesize), so the
        // converter drops it — the assistant turn keeps only its text block.
        assert_eq!(
            converted["messages"][1]["content"].as_array().map(Vec::len),
            Some(1)
        );
        assert_eq!(
            converted["messages"][1]["content"][0]["type"].as_str(),
            Some("text")
        );
    }

    #[test]
    fn openai_chat_request_to_anthropic_maps_stop_and_max_completion_tokens() {
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [{ "role": "user", "content": "hello" }],
            "max_completion_tokens": 321,
            "stop": ["END"]
        }));

        assert_eq!(converted.get("max_tokens"), Some(&json!(321)));
        assert_eq!(converted.get("stop_sequences"), Some(&json!(["END"])));
    }

    #[test]
    fn openai_responses_request_to_anthropic_accepts_string_input() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "model": "claude-test",
            "input": "hello as a bare string"
        }));

        assert_eq!(
            converted["messages"],
            json!([{
                "role": "user",
                "content": [{ "type": "text", "text": "hello as a bare string" }]
            }])
        );
    }

    #[test]
    fn openai_responses_request_to_anthropic_maps_function_call_output() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": [{
                "type": "function_call_output",
                "call_id": "call_1",
                "output": "done"
            }]
        }));

        assert_eq!(
            converted["messages"][0]["content"][0],
            json!({
                "type": "tool_result",
                "tool_use_id": "call_1",
                "content": "done"
            })
        );
    }

    #[test]
    fn openai_responses_request_to_anthropic_maps_top_level_function_call() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": [{
                "type": "function_call",
                "call_id": "call_1",
                "name": "lookup",
                "arguments": "{\"city\":\"Paris\"}"
            }]
        }));

        assert_eq!(
            converted["messages"][0]["content"][0],
            json!({
                "type": "tool_use",
                "id": "call_1",
                "name": "lookup",
                "input": { "city": "Paris" }
            })
        );
    }

    #[test]
    fn openai_responses_request_to_anthropic_preserves_reasoning_and_multimodal_parts() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": [{
                "role": "assistant",
                "content": [
                    { "type": "input_text", "text": "look" },
                    { "type": "input_image", "image_url": "https://example.com/cat.png" },
                    {
                        "type": "input_file",
                        "file_url": "https://example.com/spec.pdf",
                        "filename": "spec.pdf"
                    }
                ],
                "reasoning_content": "considering options"
            }],
            "reasoning": { "effort": "medium" }
        }));

        assert_eq!(
            converted["messages"][0]["content"][1]["type"].as_str(),
            Some("image")
        );
        assert_eq!(
            converted["messages"][0]["content"][2]["type"].as_str(),
            Some("document")
        );
        // reasoning_content is dropped from history (no synthesizable thinking
        // signature); the assistant turn keeps only text + image + document.
        assert_eq!(
            converted["messages"][0]["content"].as_array().map(Vec::len),
            Some(3)
        );
        assert_eq!(
            converted["messages"][0]["content"][0]["type"].as_str(),
            Some("text")
        );
        assert_eq!(converted["thinking"]["type"].as_str(), Some("enabled"));
        assert_eq!(converted["thinking"]["budget_tokens"], json!(2048));
    }

    #[test]
    fn openai_chat_request_to_anthropic_maps_reasoning_effort_to_thinking_budget() {
        let low = openai_chat_request_to_anthropic(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "reasoning_effort": "low"
        }));
        assert_eq!(
            low["thinking"],
            json!({ "type": "enabled", "budget_tokens": 1024 })
        );

        let high = openai_chat_request_to_anthropic(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "max_tokens": 8192,
            "reasoning_effort": "high"
        }));
        assert_eq!(
            high["thinking"],
            json!({ "type": "enabled", "budget_tokens": 4096 })
        );
    }

    #[test]
    fn openai_chat_request_to_anthropic_treats_reasoning_none_as_disabled() {
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "reasoning_effort": "none"
        }));
        assert!(converted.get("thinking").is_none());

        let responses = openai_responses_request_to_anthropic(&json!({
            "input": "hi",
            "reasoning": { "effort": "none" }
        }));
        assert!(responses.get("thinking").is_none());
    }

    #[test]
    fn openai_request_to_anthropic_preserves_explicit_thinking_budget() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": "hi",
            "max_output_tokens": 8192,
            "thinking": { "type": "enabled", "budget_tokens": 3072 },
            "reasoning": { "effort": "low" }
        }));
        assert_eq!(
            converted["thinking"],
            json!({ "type": "enabled", "budget_tokens": 3072 })
        );
    }

    #[test]
    fn openai_request_to_anthropic_omits_thinking_when_budget_cannot_fit() {
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "max_tokens": 1024,
            "reasoning_effort": "medium"
        }));
        assert_eq!(converted["max_tokens"], json!(1024));
        assert!(converted.get("thinking").is_none());
    }

    #[test]
    fn openai_responses_request_to_anthropic_maps_stop_and_max_completion_tokens() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": [{ "role": "user", "content": "hello" }],
            "max_completion_tokens": 123,
            "stop": "END"
        }));

        assert_eq!(converted.get("max_tokens"), Some(&json!(123)));
        assert_eq!(converted.get("stop_sequences"), Some(&json!("END")));
    }

    #[test]
    fn anthropic_request_to_openai_response_builds_responses_input_items() {
        let converted = anthropic_request_to_openai_response(&json!({
            "system": "You are helpful.",
            "messages": [
                {
                    "role": "assistant",
                    "content": [{
                        "type": "tool_use",
                        "id": "call_1",
                        "name": "lookup",
                        "input": { "city": "Paris" }
                    }]
                },
                {
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "call_1",
                        "content": "sunny"
                    }]
                }
            ],
            "tool_choice": { "type": "any", "disable_parallel_tool_use": true },
            "max_tokens": 256
        }));

        assert_eq!(converted["instructions"], json!("You are helpful."));
        assert_eq!(converted["max_output_tokens"], json!(256));
        assert_eq!(converted["parallel_tool_calls"], json!(false));
        assert_eq!(converted["tool_choice"], json!("required"));
        assert_eq!(converted["input"][0]["type"], json!("function_call"));
        assert_eq!(converted["input"][0]["call_id"], json!("call_1"));
        assert_eq!(converted["input"][1]["type"], json!("function_call_output"));
        assert_eq!(converted["input"][1]["call_id"], json!("call_1"));
        assert_eq!(converted["input"][1]["output"], json!("sunny"));
    }

    #[test]
    fn openai_responses_response_to_anthropic_prefers_call_id_over_item_id() {
        // Upstream function-call items expose a distinct item `id` (`fc_*`)
        // and `call_id` (`call_*`). `call_id` is what the following tool
        // result references, so it must become the Anthropic `tool_use.id`.
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_tool",
                "status": "completed",
                "output": [{
                    "id": "fc_example",
                    "call_id": "call_example",
                    "type": "function_call",
                    "name": "lookup",
                    "arguments": "{\"q\":1}"
                }],
                "usage": { "input_tokens": 8, "output_tokens": 1 }
            }),
            "test-model",
        );

        assert_eq!(converted["content"][0]["type"], json!("tool_use"));
        assert_eq!(converted["content"][0]["id"], json!("call_example"));
        assert_eq!(converted["content"][0]["name"], json!("lookup"));
        assert_eq!(converted["content"][0]["input"], json!({ "q": 1 }));
    }

    #[test]
    fn openai_responses_request_to_anthropic_prefers_call_id_over_item_id() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": [{
                "type": "function_call",
                "id": "fc_example",
                "call_id": "call_example",
                "name": "lookup",
                "arguments": "{\"q\":1}"
            }]
        }));

        assert_eq!(
            converted["messages"][0]["content"][0]["id"],
            json!("call_example")
        );
        assert_eq!(
            converted["messages"][0]["content"][0]["input"],
            json!({ "q": 1 })
        );
    }

    #[test]
    fn anthropic_request_to_openai_response_replays_tool_use_id_as_call_id() {
        let converted = anthropic_request_to_openai_response(&json!({
            "messages": [
                {
                    "role": "assistant",
                    "content": [{
                        "type": "tool_use",
                        "id": "call_example",
                        "name": "lookup",
                        "input": { "q": 1 }
                    }]
                },
                {
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "call_example",
                        "content": "42"
                    }]
                }
            ]
        }));

        let input = converted["input"].as_array().expect("input array");
        assert_eq!(input[0]["type"], json!("function_call"));
        assert_eq!(input[0]["call_id"], json!("call_example"));
        // Do not fabricate a second `fc_*` alias: `id` is optional on input
        // items and replaying the call id there would create a foreign id.
        assert!(input[0].get("id").is_none());
        assert_eq!(input[1]["type"], json!("function_call_output"));
        assert_eq!(input[1]["call_id"], json!("call_example"));
        assert_eq!(input[1]["output"], json!("42"));
    }

    #[test]
    fn responses_function_call_call_id_survives_replay_round_trip() {
        let anthropic = openai_responses_request_to_anthropic(&json!({
            "input": [{
                "type": "function_call",
                "id": "fc_example",
                "call_id": "call_example",
                "name": "lookup",
                "arguments": "{\"q\":1}"
            }]
        }));
        assert_eq!(
            anthropic["messages"][0]["content"][0]["id"],
            json!("call_example")
        );

        let responses = anthropic_request_to_openai_response(&anthropic);
        assert_eq!(
            responses["input"][0]["call_id"],
            json!("call_example"),
            "replay must keep the original call id, not the item alias"
        );
        assert!(responses["input"][0].get("id").is_none());
    }

    #[test]
    fn anthropic_request_to_openai_response_replays_three_rounds_of_reasoning_and_tools() {
        fn signed_thinking(text: &str, round: usize) -> Value {
            let item = json!({
                "type": "reasoning",
                "id": format!("rs_round_{round}"),
                "encrypted_content": format!("enc_round_{round}"),
                "summary": [{ "type": "summary_text", "text": text }]
            });
            let signature =
                encode_openai_reasoning_signature(&item, None).expect("reasoning signature");
            json!({
                "type": "thinking",
                "thinking": text,
                "signature": signature
            })
        }

        let mut messages = Vec::new();
        for round in 1..=3 {
            messages.push(json!({
                "role": "user",
                "content": [{ "type": "text", "text": format!("ask {round}") }]
            }));
            messages.push(json!({
                "role": "assistant",
                "content": [
                    signed_thinking(&format!("plan {round}"), round),
                    {
                        "type": "tool_use",
                        "id": format!("call_{round}"),
                        "name": "lookup",
                        "input": { "round": round }
                    }
                ]
            }));
            messages.push(json!({
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": format!("call_{round}"),
                    "content": format!("result {round}")
                }]
            }));
        }

        let converted = anthropic_request_to_openai_response(&json!({ "messages": messages }));
        let input = converted["input"].as_array().expect("input array");

        let mut cursor = 0usize;
        for round in 1..=3 {
            // user message
            assert_eq!(input[cursor]["type"], json!("message"), "round {round}");
            assert_eq!(
                input[cursor]["content"][0]["text"],
                json!(format!("ask {round}"))
            );
            cursor += 1;
            // reasoning item replayed from the gateway signature
            assert_eq!(input[cursor]["type"], json!("reasoning"), "round {round}");
            assert_eq!(
                input[cursor]["encrypted_content"],
                json!(format!("enc_round_{round}"))
            );
            cursor += 1;
            // function_call keyed by the call id, in history order
            assert_eq!(
                input[cursor]["type"],
                json!("function_call"),
                "round {round}"
            );
            assert_eq!(
                input[cursor]["call_id"],
                json!(format!("call_{round}")),
                "round {round} call association"
            );
            assert!(input[cursor].get("id").is_none());
            assert_eq!(
                input[cursor]["arguments"],
                json!(format!("{{\"round\":{round}}}"))
            );
            cursor += 1;
            // following tool result references the same call id
            assert_eq!(
                input[cursor]["type"],
                json!("function_call_output"),
                "round {round}"
            );
            assert_eq!(
                input[cursor]["call_id"],
                json!(format!("call_{round}")),
                "round {round} output association"
            );
            assert_eq!(input[cursor]["output"], json!(format!("result {round}")));
            cursor += 1;
        }
        assert_eq!(cursor, input.len(), "no extra input items");
    }

    #[test]
    fn anthropic_request_to_openai_response_replays_signed_reasoning_and_multimodal_parts() {
        let reasoning_item = json!({
            "type": "reasoning",
            "id": "rs_original",
            "encrypted_content": "enc_original",
            "summary": [{ "type": "summary_text", "text": "considering options" }]
        });
        let signature = encode_openai_reasoning_signature(
            &reasoning_item,
            Some(&ReasoningSignatureContext::new("provider-a", "gpt-5.2")),
        )
        .expect("signature");
        let converted = anthropic_request_to_openai_response(&json!({
            "thinking": { "type": "enabled", "budget_tokens": 2048 },
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "look" },
                        {
                            "type": "image",
                            "source": { "type": "url", "url": "https://example.com/cat.png" }
                        },
                        {
                            "type": "document",
                            "title": "spec.pdf",
                            "source": { "type": "url", "url": "https://example.com/spec.pdf" }
                        }
                    ]
                },
                {
                    "role": "assistant",
                    "content": [{
                        "type": "thinking",
                        "thinking": "considering options",
                        "signature": signature
                    }]
                }
            ]
        }));

        assert_eq!(
            converted["input"][0]["content"][1]["type"].as_str(),
            Some("input_image")
        );
        assert_eq!(
            converted["input"][0]["content"][2]["type"].as_str(),
            Some("input_file")
        );
        assert_eq!(converted["reasoning"]["effort"].as_str(), Some("medium"));
        assert_eq!(converted["input"][1], reasoning_item);
    }

    #[test]
    fn anthropic_request_to_openai_response_drops_unsigned_thinking_history() {
        let converted = anthropic_request_to_openai_response(&json!({
            "messages": [
                { "role": "user", "content": "hi" },
                {
                    "role": "assistant",
                    "content": [
                        { "type": "thinking", "thinking": "internal" },
                        { "type": "text", "text": "hello" }
                    ]
                }
            ]
        }));

        assert_eq!(converted["input"][0]["type"].as_str(), Some("message"));
        assert_eq!(converted["input"][1]["type"].as_str(), Some("message"));
        assert_eq!(
            converted["input"][1]["content"][0]["text"].as_str(),
            Some("hello")
        );
        assert!(
            converted["input"]
                .as_array()
                .expect("input array")
                .iter()
                .all(|item| item["type"].as_str() != Some("reasoning"))
        );
    }

    #[test]
    fn reasoning_signature_rejects_a_different_backend() {
        let item = json!({
            "type": "reasoning",
            "id": "rs_original",
            "encrypted_content": "enc_original",
            "summary": [{ "type": "summary_text", "text": "plan" }]
        });
        let signature = encode_openai_reasoning_signature(
            &item,
            Some(&ReasoningSignatureContext::new("provider-a", "gpt-5.2")),
        )
        .expect("signature");

        assert!(
            decode_openai_reasoning_signature(
                &signature,
                Some(&ReasoningSignatureContext::new("provider-b", "gpt-5.2")),
            )
            .is_none(),
            "a signature from another provider must not be replayed"
        );
        assert!(
            decode_openai_reasoning_signature(
                &signature,
                Some(&ReasoningSignatureContext::new("provider-a", "gpt-5.1")),
            )
            .is_none(),
            "a signature from another model must not be replayed"
        );
        assert_eq!(
            decode_openai_reasoning_signature(
                &signature,
                Some(&ReasoningSignatureContext::new("provider-a", "gpt-5.2")),
            ),
            Some(item.clone())
        );
    }

    fn signed_test_context(
        provider: &str,
        model: &str,
        protocol: &str,
        api_key: Option<&str>,
        client_key_id: i64,
        base_url: &str,
        key_seed: u8,
    ) -> ReasoningSignatureContext {
        ReasoningSignatureContext::signed(
            std::sync::Arc::new([key_seed; 32]),
            ReasoningSignatureScope::new(
                provider,
                model,
                protocol,
                api_key,
                client_key_id,
                base_url,
            ),
        )
    }

    #[test]
    fn signed_reasoning_signature_round_trips_with_matching_scope() {
        let item = json!({
            "type": "reasoning",
            "id": "rs_original",
            "encrypted_content": "enc_original",
            "summary": [{ "type": "summary_text", "text": "plan" }]
        });
        let context = signed_test_context(
            "provider-a",
            "gpt-5.2",
            "openai-responses",
            Some("sk-upstream-secret"),
            42,
            "https://api.example.com/v1",
            7,
        );
        let signature =
            encode_openai_reasoning_signature(&item, Some(&context)).expect("signature");
        assert!(
            signature.starts_with(REASONING_SIGNATURE_PREFIX_V2),
            "a signed context must emit an authenticated envelope"
        );

        let encoded = signature
            .strip_prefix(REASONING_SIGNATURE_PREFIX_V2)
            .expect("v2 body");
        let (payload_segment, mac_segment) = encoded.split_once('.').expect("payload.mac");
        assert_eq!(URL_SAFE_NO_PAD.decode(mac_segment).expect("mac").len(), 32);
        let payload: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload_segment).expect("payload"))
                .expect("payload json");
        assert_eq!(payload["v"], json!(2));
        let scope = payload["scope"].as_str().expect("scope string");
        assert!(scope.contains(&upstream_credential_fingerprint(Some("sk-upstream-secret"))));
        assert!(!scope.contains("sk-upstream-secret"), "no raw key in scope");
        assert_eq!(scope.split('\u{1f}').count(), 6);

        assert_eq!(
            decode_openai_reasoning_signature(&signature, Some(&context)),
            Some(item)
        );
    }

    #[test]
    fn prompt_cache_key_is_stable_scoped_and_opaque() {
        let key = prompt_cache_key_for_scope(
            7,
            "openai",
            "gpt-6.2-sol",
            "openai-responses",
            Some("sk-upstream-secret"),
            "https://api.openai.com/v1",
        );
        assert!(key.starts_with("ccgw-"));
        assert_eq!(key.len(), 37, "prefix + 32 hex chars");
        assert!(!key.contains("sk-upstream-secret"));
        assert!(!key.contains("gpt-6.2-sol"));

        assert_eq!(
            key,
            prompt_cache_key_for_scope(
                7,
                "openai",
                "gpt-6.2-sol",
                "openai-responses",
                Some("sk-upstream-secret"),
                "https://api.openai.com/v1",
            ),
            "same scope must derive the same key"
        );

        for changed in [
            prompt_cache_key_for_scope(
                8,
                "openai",
                "gpt-6.2-sol",
                "openai-responses",
                Some("sk-upstream-secret"),
                "https://api.openai.com/v1",
            ),
            prompt_cache_key_for_scope(
                7,
                "other",
                "gpt-6.2-sol",
                "openai-responses",
                Some("sk-upstream-secret"),
                "https://api.openai.com/v1",
            ),
            prompt_cache_key_for_scope(
                7,
                "openai",
                "gpt-6.2-astra",
                "openai-responses",
                Some("sk-upstream-secret"),
                "https://api.openai.com/v1",
            ),
            prompt_cache_key_for_scope(
                7,
                "openai",
                "gpt-6.2-sol",
                "openai-responses",
                Some("sk-rotated"),
                "https://api.openai.com/v1",
            ),
            prompt_cache_key_for_scope(
                7,
                "openai",
                "gpt-6.2-sol",
                "openai-responses",
                Some("sk-upstream-secret"),
                "https://relay.example.com/v1",
            ),
        ] {
            assert_ne!(key, changed, "every scope dimension must isolate the key");
        }
    }

    #[test]
    fn signed_reasoning_signature_rejects_scope_mismatch() {
        let item = json!({
            "type": "reasoning",
            "id": "rs_original",
            "encrypted_content": "enc_original"
        });
        let context = signed_test_context(
            "provider-a",
            "gpt-5.2",
            "openai-responses",
            Some("key-a"),
            1,
            "https://a.example/v1",
            7,
        );
        let signature =
            encode_openai_reasoning_signature(&item, Some(&context)).expect("signature");

        let mismatches = [
            signed_test_context(
                "provider-b",
                "gpt-5.2",
                "openai-responses",
                Some("key-a"),
                1,
                "https://a.example/v1",
                7,
            ),
            signed_test_context(
                "provider-a",
                "gpt-5.1",
                "openai-responses",
                Some("key-a"),
                1,
                "https://a.example/v1",
                7,
            ),
            signed_test_context(
                "provider-a",
                "gpt-5.2",
                "openai-chat",
                Some("key-a"),
                1,
                "https://a.example/v1",
                7,
            ),
            signed_test_context(
                "provider-a",
                "gpt-5.2",
                "openai-responses",
                Some("key-b"),
                1,
                "https://a.example/v1",
                7,
            ),
            signed_test_context(
                "provider-a",
                "gpt-5.2",
                "openai-responses",
                None,
                1,
                "https://a.example/v1",
                7,
            ),
            signed_test_context(
                "provider-a",
                "gpt-5.2",
                "openai-responses",
                Some("key-a"),
                2,
                "https://a.example/v1",
                7,
            ),
            signed_test_context(
                "provider-a",
                "gpt-5.2",
                "openai-responses",
                Some("key-a"),
                1,
                "https://b.example/v1",
                7,
            ),
            signed_test_context(
                "provider-a",
                "gpt-5.2",
                "openai-responses",
                Some("key-a"),
                1,
                "https://a.example/v1",
                8,
            ),
        ];
        for mismatch in mismatches {
            assert!(
                decode_openai_reasoning_signature(&signature, Some(&mismatch)).is_none(),
                "signature must not validate outside its exact scope"
            );
        }
        assert_eq!(
            decode_openai_reasoning_signature(&signature, Some(&context)),
            Some(item)
        );
    }

    #[test]
    fn signed_reasoning_signature_rejects_tampered_payload_or_mac() {
        let item = json!({
            "type": "reasoning",
            "id": "rs_original",
            "encrypted_content": "enc_original"
        });
        let context = signed_test_context(
            "provider-a",
            "gpt-5.2",
            "openai-responses",
            Some("key-a"),
            1,
            "https://a.example/v1",
            7,
        );
        let signature =
            encode_openai_reasoning_signature(&item, Some(&context)).expect("signature");
        let encoded = signature
            .strip_prefix(REASONING_SIGNATURE_PREFIX_V2)
            .expect("v2 body");
        let (payload_segment, mac_segment) = encoded.split_once('.').expect("payload.mac");

        let bad_mac = format!(
            "{REASONING_SIGNATURE_PREFIX_V2}{payload_segment}.{}",
            URL_SAFE_NO_PAD.encode([0_u8; 32])
        );
        assert!(
            decode_openai_reasoning_signature(&bad_mac, Some(&context)).is_none(),
            "MAC mismatch must be rejected"
        );

        let mut tampered = URL_SAFE_NO_PAD.decode(payload_segment).expect("payload");
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        let bad_payload = format!(
            "{REASONING_SIGNATURE_PREFIX_V2}{}.{mac_segment}",
            URL_SAFE_NO_PAD.encode(&tampered)
        );
        assert!(
            decode_openai_reasoning_signature(&bad_payload, Some(&context)).is_none(),
            "payload tampering must invalidate the MAC"
        );

        let truncated = format!(
            "{REASONING_SIGNATURE_PREFIX_V2}{payload_segment}.{}",
            &mac_segment[..mac_segment.len() - 2]
        );
        assert!(
            decode_openai_reasoning_signature(&truncated, Some(&context)).is_none(),
            "truncated MACs must be rejected"
        );
    }

    #[test]
    fn legacy_reasoning_signatures_are_only_accepted_without_a_signing_key() {
        let item = json!({
            "type": "reasoning",
            "id": "rs_original",
            "encrypted_content": "enc_original"
        });
        let legacy_context = ReasoningSignatureContext::new("provider-a", "gpt-5.2");
        let legacy =
            encode_openai_reasoning_signature(&item, Some(&legacy_context)).expect("signature");
        assert!(legacy.starts_with(REASONING_SIGNATURE_PREFIX));

        let signed = signed_test_context(
            "provider-a",
            "gpt-5.2",
            "openai-responses",
            None,
            1,
            "https://a.example/v1",
            7,
        );
        assert!(
            decode_openai_reasoning_signature(&legacy, Some(&signed)).is_none(),
            "production (signing key present) must reject unauthenticated v1 envelopes"
        );
        assert_eq!(
            decode_openai_reasoning_signature(&legacy, Some(&legacy_context)),
            Some(item.clone())
        );
        assert_eq!(decode_openai_reasoning_signature(&legacy, None), Some(item));
    }

    #[test]
    fn reasoning_signature_rejects_oversized_and_malformed_input() {
        let context = signed_test_context(
            "provider-a",
            "gpt-5.2",
            "openai-responses",
            Some("key-a"),
            1,
            "https://a.example/v1",
            7,
        );
        let oversized = format!(
            "{REASONING_SIGNATURE_PREFIX_V2}{}",
            "A".repeat(MAX_REASONING_SIGNATURE_BYTES)
        );
        assert!(decode_openai_reasoning_signature(&oversized, Some(&context)).is_none());
        assert!(
            decode_openai_reasoning_signature(
                &format!("{REASONING_SIGNATURE_PREFIX_V2}not-base64"),
                Some(&context)
            )
            .is_none()
        );
        assert!(
            decode_openai_reasoning_signature(
                &format!("{REASONING_SIGNATURE_PREFIX_V2}eyJ2IjoyfQ"),
                Some(&context)
            )
            .is_none(),
            "a v2 envelope without a MAC segment must be rejected"
        );
        assert!(
            decode_openai_reasoning_signature(
                &format!("{REASONING_SIGNATURE_PREFIX_V2}eyJ2IjoyfQ.c2ln"),
                None
            )
            .is_none(),
            "v2 requires a signing context"
        );
        assert!(
            decode_openai_reasoning_signature("not-a-gateway-signature", Some(&context)).is_none()
        );
    }

    #[test]
    fn signed_reasoning_signature_requires_encrypted_content() {
        let key = std::sync::Arc::new([7_u8; 32]);
        let scope = ReasoningSignatureScope::new(
            "provider-a",
            "gpt-5.2",
            "openai-responses",
            Some("key-a"),
            1,
            "https://a.example/v1",
        );
        let context = ReasoningSignatureContext::signed(key.clone(), scope.clone());

        assert!(
            encode_openai_reasoning_signature(&json!({ "type": "reasoning" }), Some(&context))
                .is_none()
        );
        assert!(
            encode_openai_reasoning_signature(
                &json!({ "type": "reasoning", "encrypted_content": "   " }),
                Some(&context)
            )
            .is_none()
        );

        let payload = json!({
            "v": 2,
            "scope": scope.binding_string(),
            "item": { "type": "reasoning" }
        });
        let payload_bytes = serde_json::to_vec(&payload).expect("payload");
        let mac = reasoning_hmac(key.as_ref(), &payload_bytes);
        let signature = format!(
            "{REASONING_SIGNATURE_PREFIX_V2}{}.{}",
            URL_SAFE_NO_PAD.encode(&payload_bytes),
            URL_SAFE_NO_PAD.encode(mac)
        );
        assert!(
            decode_openai_reasoning_signature(&signature, Some(&context)).is_none(),
            "an authenticated envelope without encrypted_content is not replayable"
        );
    }

    #[test]
    fn openai_responses_response_to_anthropic_preserves_encrypted_reasoning_state() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "status": "completed",
                "output": [
                    {
                        "id": "rs_1",
                        "type": "reasoning",
                        "encrypted_content": "enc_1",
                        "summary": [{ "type": "summary_text", "text": "plan" }]
                    },
                    {
                        "id": "rs_2",
                        "type": "reasoning",
                        "encrypted_content": "enc_2"
                    },
                    {
                        "id": "out_1",
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": "done" }]
                    }
                ]
            }),
            "test-model",
        );

        assert_eq!(converted["content"][0]["type"].as_str(), Some("thinking"));
        assert_eq!(converted["content"][0]["thinking"].as_str(), Some("plan"));
        let signature = converted["content"][0]["signature"]
            .as_str()
            .expect("signature");
        assert_eq!(
            decode_openai_reasoning_signature(signature, None)
                .expect("decoded item")["encrypted_content"]
                .as_str(),
            Some("enc_1")
        );
        assert_eq!(
            converted["content"][1]["type"].as_str(),
            Some("redacted_thinking")
        );
        assert!(
            converted["content"][1]["data"]
                .as_str()
                .expect("data")
                .starts_with(REASONING_SIGNATURE_PREFIX)
        );
        assert_eq!(converted["content"][2]["type"].as_str(), Some("text"));
    }

    #[test]
    fn openai_responses_response_to_anthropic_reads_reasoning_content_array() {
        let item = json!({
            "id": "rs_content",
            "type": "reasoning",
            "encrypted_content": "enc_content",
            "content": [{ "type": "reasoning_text", "text": "step by step" }]
        });
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "status": "completed",
                "output": [
                    item,
                    {
                        "id": "msg_1",
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": "final" }]
                    }
                ]
            }),
            "test-model",
        );

        assert_eq!(converted["content"][0]["type"].as_str(), Some("thinking"));
        assert_eq!(
            converted["content"][0]["thinking"].as_str(),
            Some("step by step")
        );
        let signature = converted["content"][0]["signature"]
            .as_str()
            .expect("signature");
        assert_eq!(
            decode_openai_reasoning_signature(signature, None).expect("decoded")
                ["encrypted_content"]
                .as_str(),
            Some("enc_content")
        );
        assert_eq!(converted["content"][1]["type"].as_str(), Some("text"));
    }

    #[test]
    fn anthropic_response_to_openai_response_restores_signed_reasoning_item() {
        let item = json!({
            "type": "reasoning",
            "id": "rs_original",
            "encrypted_content": "enc_original",
            "summary": [{ "type": "summary_text", "text": "plan" }]
        });
        let signature = encode_openai_reasoning_signature(
            &item,
            Some(&ReasoningSignatureContext::new("p", "m")),
        )
        .expect("signature");
        let converted = anthropic_response_to_openai_response(
            &json!({
                "content": [
                    { "type": "thinking", "thinking": "plan", "signature": signature },
                    { "type": "text", "text": "hello" }
                ]
            }),
            "test-model",
        );

        assert_eq!(converted["output"][0], item);
    }

    #[test]
    fn openai_responses_request_to_anthropic_drops_top_level_reasoning_item() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": [{
                "type": "reasoning",
                "summary": [{ "type": "summary_text", "text": "considering options" }]
            }]
        }));

        // Top-level `reasoning` items carry no cryptographic signature, so they
        // can't be synthesized into Anthropic thinking blocks; the converter
        // drops them, leaving no message in history.
        assert_eq!(converted["messages"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn openai_chat_request_to_anthropic_merges_consecutive_tool_results() {
        // Parallel tool results arrive as separate OpenAI `tool` messages;
        // Anthropic requires alternating roles, so they must collapse into one
        // user turn holding multiple tool_result blocks.
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [
                { "role": "user", "content": "weather in Paris and London?" },
                {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [
                        { "id": "call_1", "type": "function", "function": { "name": "weather", "arguments": "{\"city\":\"Paris\"}" } },
                        { "id": "call_2", "type": "function", "function": { "name": "weather", "arguments": "{\"city\":\"London\"}" } }
                    ]
                },
                { "role": "tool", "tool_call_id": "call_1", "content": "sunny" },
                { "role": "tool", "tool_call_id": "call_2", "content": "rainy" }
            ]
        }));

        let messages = converted["messages"].as_array().expect("messages array");
        let roles: Vec<&str> = messages
            .iter()
            .map(|m| m["role"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(roles, vec!["user", "assistant", "user"]);
        let merged = messages[2]["content"].as_array().expect("merged content");
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0]["type"].as_str(), Some("tool_result"));
        assert_eq!(merged[1]["type"].as_str(), Some("tool_result"));
        assert_eq!(merged[0]["tool_use_id"].as_str(), Some("call_1"));
        assert_eq!(merged[1]["tool_use_id"].as_str(), Some("call_2"));
    }

    #[test]
    fn openai_chat_request_to_anthropic_replaces_null_tool_ids() {
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [
                {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": null,
                        "type": "function",
                        "function": { "name": null, "arguments": "{}" }
                    }]
                },
                { "role": "tool", "tool_call_id": null, "content": "ok" }
            ]
        }));

        let blocks = converted["messages"][0]["content"]
            .as_array()
            .expect("assistant content");
        assert_eq!(blocks[0]["type"].as_str(), Some("tool_use"));
        assert_eq!(blocks[0]["id"].as_str(), Some("tool_call"));
        assert_eq!(blocks[0]["name"].as_str(), Some("tool"));
        let result = &converted["messages"][1]["content"][0];
        assert_eq!(result["tool_use_id"].as_str(), Some("tool_result"));
    }

    #[test]
    fn openai_chat_request_to_anthropic_tool_message_image_part_becomes_tool_result_image() {
        // Reverse of the forward-direction safeguard: media echoed inside an
        // OpenAI `tool` message must land in `tool_result.content` as an image
        // block, not be flattened into text (which would lose the screenshot
        // and could re-inject base64 as prompt tokens).
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [
                { "role": "user", "content": "take a screenshot" },
                {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "screenshot", "arguments": "{}" }
                    }]
                },
                {
                    "role": "tool",
                    "tool_call_id": "call_1",
                    "content": [
                        { "type": "text", "text": "captured" },
                        {
                            "type": "image_url",
                            "image_url": { "url": "data:image/png;base64,QUJD" }
                        }
                    ]
                }
            ]
        }));

        let tool_result = &converted["messages"][2]["content"][0];
        assert_eq!(tool_result["type"], json!("tool_result"));
        let content = tool_result["content"].as_array().expect("content array");
        assert_eq!(content[0], json!({ "type": "text", "text": "captured" }));
        assert_eq!(content[1]["type"], json!("image"));
        assert_eq!(content[1]["source"]["type"], json!("base64"));
        assert_eq!(content[1]["source"]["media_type"], json!("image/png"));
        assert_eq!(content[1]["source"]["data"], json!("QUJD"));
        assert!(!converted.to_string().contains("\"text\":\"QUJD\""));
    }

    #[test]
    fn openai_chat_request_to_anthropic_unknown_tool_part_is_not_stringified() {
        // An unparseable part must not dump its raw payload (often base64)
        // back into the prompt as text.
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [{
                "role": "tool",
                "tool_call_id": "call_1",
                "content": [{
                    "type": "computer_screenshot",
                    "encoding": "base64",
                    "payload": "QUJDREVGR0g="
                }]
            }]
        }));

        let tool_result = &converted["messages"][0]["content"][0];
        assert_eq!(tool_result["content"], json!(""));
        assert!(!converted.to_string().contains("QUJDREVGR0g="));
    }

    #[test]
    fn openai_responses_request_to_anthropic_function_output_image_becomes_tool_result_image() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": [
                { "role": "user", "content": "take a screenshot" },
                { "type": "function_call", "call_id": "call_1", "name": "screenshot", "arguments": "{}" },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": [
                        { "type": "input_text", "text": "captured" },
                        {
                            "type": "input_image",
                            "image_url": "data:image/png;base64,QUJD"
                        }
                    ]
                }
            ]
        }));

        let tool_result = &converted["messages"][2]["content"][0];
        assert_eq!(tool_result["type"], json!("tool_result"));
        let content = tool_result["content"].as_array().expect("content array");
        assert_eq!(content[0], json!({ "type": "text", "text": "captured" }));
        assert_eq!(content[1]["type"], json!("image"));
        assert_eq!(content[1]["source"]["data"], json!("QUJD"));
    }

    #[test]
    fn openai_responses_request_to_anthropic_function_output_file_becomes_document() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": [{
                "type": "function_call_output",
                "call_id": "call_1",
                "output": [{
                    "type": "input_file",
                    "filename": "report.pdf",
                    "file_data": "JVBERi0x"
                }]
            }]
        }));

        let tool_result = &converted["messages"][0]["content"][0];
        let content = tool_result["content"].as_array().expect("content array");
        assert_eq!(content[0]["type"], json!("document"));
        assert_eq!(content[0]["source"]["type"], json!("base64"));
        assert_eq!(content[0]["source"]["media_type"], json!("application/pdf"));
        assert_eq!(content[0]["source"]["data"], json!("JVBERi0x"));
        assert_eq!(content[0]["title"], json!("report.pdf"));
    }

    #[test]
    fn openai_chat_request_to_anthropic_whitespace_tool_content_is_not_an_empty_text_block() {
        // Whitespace-only `tool` content must not become an empty text block
        // (Anthropic rejects those); an empty string is valid tool content.
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [{
                "role": "tool",
                "tool_call_id": "call_1",
                "content": "  \n\t "
            }]
        }));

        assert_eq!(converted["messages"][0]["content"][0]["content"], json!(""));
    }

    #[test]
    fn openai_chat_request_to_anthropic_missing_tool_content_is_empty_string() {
        // A `tool` message without `content` must not become an empty text
        // block; an empty string is the valid representation.
        let converted = openai_chat_request_to_anthropic(&json!({
            "messages": [{
                "role": "tool",
                "tool_call_id": "call_1"
            }]
        }));

        assert_eq!(converted["messages"][0]["content"][0]["content"], json!(""));
    }

    #[test]
    fn openai_responses_request_to_anthropic_merges_consecutive_function_items() {
        let converted = openai_responses_request_to_anthropic(&json!({
            "input": [
                { "role": "user", "content": "weather in Paris and London?" },
                { "type": "function_call", "call_id": "call_1", "name": "weather", "arguments": "{\"city\":\"Paris\"}" },
                { "type": "function_call", "call_id": "call_2", "name": "weather", "arguments": "{\"city\":\"London\"}" },
                { "type": "function_call_output", "call_id": "call_1", "output": "sunny" },
                { "type": "function_call_output", "call_id": "call_2", "output": "rainy" }
            ]
        }));

        let messages = converted["messages"].as_array().expect("messages array");
        let roles: Vec<&str> = messages
            .iter()
            .map(|m| m["role"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(roles, vec!["user", "assistant", "user"]);
        assert_eq!(messages[1]["content"].as_array().map(Vec::len), Some(2));
        assert_eq!(messages[2]["content"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn openai_chat_response_to_anthropic_preserves_cache_breakdown() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_123",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "hello" }
                }],
                "usage": {
                    "prompt_tokens": 10,
                    "completion_tokens": 5,
                    "cache_read_tokens": 4,
                    "cache_creation_tokens": 2
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["cache_read_input_tokens"], 4);
        assert_eq!(converted["usage"]["cache_creation_input_tokens"], 2);
    }

    #[test]
    fn openai_chat_response_to_anthropic_preserves_nested_cache_write_usage() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_cache_write",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "hello" }
                }],
                "usage": {
                    "prompt_tokens": 5021,
                    "completion_tokens": 5,
                    "prompt_tokens_details": {
                        "cached_tokens": 0,
                        "cache_write_tokens": 5018,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 5018,
                            "ttl_12h_tokens": 0
                        }
                    }
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["input_tokens"], json!(3));
        assert_eq!(
            converted["usage"]["cache_creation_input_tokens"],
            json!(5018)
        );
        assert_eq!(converted["usage"]["output_tokens"], json!(5));
    }

    #[test]
    fn openai_chat_response_to_anthropic_falls_back_to_cache_write_ttl_split() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_ttl_only",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "hello" }
                }],
                "usage": {
                    "prompt_tokens": 5010,
                    "completion_tokens": 5,
                    "prompt_tokens_details": {
                        "cached_tokens": 5,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 4000,
                            "ttl_12h_tokens": 1000
                        }
                    }
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["input_tokens"], json!(5));
        assert_eq!(converted["usage"]["cache_read_input_tokens"], json!(5));
        assert_eq!(
            converted["usage"]["cache_creation_input_tokens"],
            json!(5000)
        );
    }

    #[test]
    fn openai_chat_response_to_anthropic_does_not_double_count_cache_write_ttl() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_write_total",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "hello" }
                }],
                "usage": {
                    "prompt_tokens": 10000,
                    "completion_tokens": 5,
                    "prompt_tokens_details": {
                        "cache_write_tokens": 6000,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 4000,
                            "ttl_12h_tokens": 2000
                        }
                    }
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["input_tokens"], json!(4000));
        assert_eq!(
            converted["usage"]["cache_creation_input_tokens"],
            json!(6000)
        );
    }

    #[test]
    fn openai_chat_response_to_anthropic_keeps_zero_cache_write_usage() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_zero_write",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "hello" }
                }],
                "usage": {
                    "prompt_tokens": 100,
                    "completion_tokens": 2,
                    "prompt_tokens_details": {
                        "cache_write_tokens": 0,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 0,
                            "ttl_12h_tokens": 0
                        }
                    }
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["input_tokens"], json!(100));
        assert_eq!(converted["usage"]["cache_creation_input_tokens"], json!(0));
    }

    #[test]
    fn openai_chat_response_to_anthropic_omits_empty_text_before_tool_use() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_tool",
                "choices": [{
                    "index": 0,
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_261b2a20d01a4c46b7857574",
                            "type": "function",
                            "function": {
                                "name": "Bash",
                                "arguments": "{\"command\":\"git add output/ clean.jsonl\",\"description\":\"Stage output dir and clean.jsonl\"}"
                            }
                        }]
                    }
                }],
                "usage": {
                    "cached_tokens": 103847,
                    "completion_tokens": 30,
                    "input_tokens": 115386,
                    "output_tokens": 30,
                    "prompt_tokens": 115386,
                    "total_tokens": 115416
                }
            }),
            "claude-sonnet-4-6",
        );

        let content = converted["content"].as_array().expect("content array");
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"].as_str(), Some("tool_use"));
        assert_eq!(
            content[0]["input"],
            json!({
                "command": "git add output/ clean.jsonl",
                "description": "Stage output dir and clean.jsonl"
            })
        );
        assert_eq!(converted["stop_reason"].as_str(), Some("tool_use"));
        assert_eq!(converted["usage"]["input_tokens"], json!(11539));
        assert_eq!(converted["usage"]["cache_read_input_tokens"], json!(103847));
    }

    #[test]
    fn openai_chat_response_to_anthropic_defaults_null_finish_reason_to_end_turn() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_null_finish",
                "choices": [{
                    "index": 0,
                    "finish_reason": null,
                    "message": {
                        "role": "assistant",
                        "content": "Generate the HTML analysis document for algo-lab3 project into docs/ directory.",
                        "reasoning_content": "The user wants me to generate an HTML document."
                    }
                }],
                "usage": {
                    "cached_tokens": 0,
                    "completion_tokens": 0,
                    "input_tokens": 0,
                    "output_tokens": 0,
                    "prompt_tokens": 0,
                    "total_tokens": 0
                }
            }),
            "claude-sonnet-4-6",
        );

        assert_eq!(converted["stop_reason"].as_str(), Some("end_turn"));
        assert_eq!(converted["content"][0]["type"].as_str(), Some("thinking"));
        assert_eq!(
            converted["content"][1]["text"].as_str(),
            Some("Generate the HTML analysis document for algo-lab3 project into docs/ directory.")
        );
    }

    #[test]
    fn openai_chat_response_to_anthropic_defaults_null_finish_reason_with_tools_to_tool_use() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_null_tool",
                "choices": [{
                    "index": 0,
                    "finish_reason": null,
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "Bash",
                                "arguments": "{\"command\":\"git status\"}"
                            }
                        }]
                    }
                }],
                "usage": {
                    "prompt_tokens": 9,
                    "completion_tokens": 4
                }
            }),
            "claude-sonnet-4-6",
        );

        assert_eq!(converted["stop_reason"].as_str(), Some("tool_use"));
        assert_eq!(converted["content"][0]["type"].as_str(), Some("tool_use"));
        assert_eq!(
            converted["content"][0]["input"],
            json!({ "command": "git status" })
        );
    }

    #[test]
    fn openai_chat_response_to_anthropic_treats_stop_with_tools_as_tool_use() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_stop_tool",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "Bash",
                                "arguments": "{\"command\":\"git status\"}"
                            }
                        }]
                    }
                }],
                "usage": {
                    "prompt_tokens": 9,
                    "completion_tokens": 4
                }
            }),
            "claude-sonnet-4-6",
        );

        assert_eq!(converted["stop_reason"].as_str(), Some("tool_use"));
        assert_eq!(converted["content"][0]["type"].as_str(), Some("tool_use"));
    }

    #[test]
    fn openai_chat_response_to_anthropic_preserves_max_tokens_with_tools() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_length_tool",
                "choices": [{
                    "index": 0,
                    "finish_reason": "length",
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "Bash",
                                "arguments": "{\"command\":\"git status\""
                            }
                        }]
                    }
                }],
                "usage": {
                    "prompt_tokens": 9,
                    "completion_tokens": 4
                }
            }),
            "claude-sonnet-4-6",
        );

        assert_eq!(converted["stop_reason"].as_str(), Some("max_tokens"));
    }

    #[test]
    fn openai_chat_response_to_anthropic_keeps_tool_input_as_object() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_raw_tool",
                "choices": [{
                    "index": 0,
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [
                            {
                                "id": "call_empty",
                                "type": "function",
                                "function": {
                                    "name": "Noop",
                                    "arguments": "   "
                                }
                            },
                            {
                                "id": "call_bad",
                                "type": "function",
                                "function": {
                                    "name": "Bash",
                                    "arguments": "{\"command\":\"git status\""
                                }
                            },
                            {
                                "id": "call_array",
                                "type": "function",
                                "function": {
                                    "name": "List",
                                    "arguments": "[\"git\", \"status\"]"
                                }
                            }
                        ]
                    }
                }]
            }),
            "claude-sonnet-4-6",
        );

        assert_eq!(converted["content"][0]["input"], json!({}));
        assert_eq!(
            converted["content"][1]["input"],
            json!({ "_raw": "{\"command\":\"git status\"" })
        );
        assert_eq!(
            converted["content"][2]["input"],
            json!({ "_raw": "[\"git\", \"status\"]" })
        );
    }

    #[test]
    fn openai_chat_response_to_anthropic_preserves_reasoning_content() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "choices": [{
                    "message": {
                        "content": "done",
                        "reasoning_content": "considering options"
                    }
                }]
            }),
            "claude-test",
        );

        assert_eq!(converted["content"][0]["type"].as_str(), Some("thinking"));
        assert_eq!(
            converted["content"][0]["thinking"].as_str(),
            Some("considering options")
        );
        assert_eq!(converted["content"][1]["type"].as_str(), Some("text"));
    }

    #[test]
    fn openai_chat_response_to_anthropic_preserves_multimodal_content() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "choices": [{
                    "message": {
                        "content": [
                            { "type": "text", "text": "see attachment" },
                            {
                                "type": "image_url",
                                "image_url": { "url": "https://example.com/cat.png" }
                            },
                            {
                                "type": "file",
                                "file": {
                                    "file_url": "https://example.com/spec.pdf",
                                    "filename": "spec.pdf"
                                }
                            }
                        ]
                    }
                }]
            }),
            "claude-test",
        );

        assert_eq!(converted["content"][0]["type"].as_str(), Some("text"));
        assert_eq!(converted["content"][1]["type"].as_str(), Some("image"));
        assert_eq!(
            converted["content"][1]["source"]["url"].as_str(),
            Some("https://example.com/cat.png")
        );
        assert_eq!(converted["content"][2]["type"].as_str(), Some("document"));
        assert_eq!(
            converted["content"][2]["source"]["url"].as_str(),
            Some("https://example.com/spec.pdf")
        );
        assert_eq!(converted["content"][2]["title"].as_str(), Some("spec.pdf"));
    }

    #[test]
    fn openai_chat_response_to_anthropic_rebuilds_anthropic_input_tokens_from_total() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_123",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": { "role": "assistant", "content": "hello" }
                }],
                "usage": {
                    "prompt_tokens": 12,
                    "completion_tokens": 5,
                    "cache_read_tokens": 4,
                    "cache_creation_tokens": 3
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["input_tokens"], json!(5));
        assert_eq!(converted["usage"]["cache_read_input_tokens"], json!(4));
        assert_eq!(converted["usage"]["cache_creation_input_tokens"], json!(3));
    }

    #[test]
    fn openai_chat_response_to_anthropic_preserves_refusal_text() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_refusal",
                "choices": [{
                    "index": 0,
                    "finish_reason": "content_filter",
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "refusal": "I can't help with that."
                    }
                }],
                "usage": {
                    "prompt_tokens": 4,
                    "completion_tokens": 3
                }
            }),
            "test-model",
        );

        assert_eq!(
            converted["content"][0]["text"],
            json!("I can't help with that.")
        );
        assert_eq!(
            converted["content"].as_array().map(Vec::len),
            Some(1),
            "refusal must be emitted exactly once"
        );
        assert_eq!(converted["stop_reason"], json!("refusal"));
    }

    #[test]
    fn openai_chat_response_to_anthropic_reads_reasoning_alias_and_legacy_function_call() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_legacy",
                "choices": [{
                    "index": 0,
                    "finish_reason": "stop",
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "reasoning": "considering options",
                        "function_call": {
                            "name": "weather",
                            "arguments": "{\"city\":\"Paris\"}"
                        }
                    }
                }],
                "usage": { "prompt_tokens": 4, "completion_tokens": 2 }
            }),
            "test-model",
        );

        assert_eq!(converted["content"][0]["type"], json!("thinking"));
        assert_eq!(
            converted["content"][0]["thinking"],
            json!("considering options")
        );
        assert_eq!(converted["content"][1]["type"], json!("tool_use"));
        assert_eq!(converted["content"][1]["name"], json!("weather"));
        assert_eq!(converted["content"][1]["input"]["city"], json!("Paris"));
        assert_eq!(converted["stop_reason"], json!("tool_use"));
    }

    #[test]
    fn openai_chat_response_to_anthropic_maps_context_window_finish_to_max_tokens() {
        let converted = openai_chat_response_to_anthropic(
            &json!({
                "id": "chatcmpl_context_limit",
                "choices": [{
                    "index": 0,
                    "finish_reason": "model_context_window_exceeded",
                    "message": { "role": "assistant" }
                }],
                "usage": {
                    "prompt_tokens": 0,
                    "completion_tokens": 0,
                    "total_tokens": 0
                }
            }),
            "test-model",
        );

        assert_eq!(converted["stop_reason"], json!("max_tokens"));
        assert_eq!(converted["content"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn openai_responses_response_to_anthropic_maps_context_window_status_to_max_tokens() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_context_limit",
                "status": "incomplete",
                "incomplete_details": {
                    "reason": "context_length_exceeded"
                },
                "output": [],
                "usage": {
                    "input_tokens": 0,
                    "output_tokens": 0,
                    "total_tokens": 0
                }
            }),
            "test-model",
        );

        assert_eq!(converted["stop_reason"], json!("max_tokens"));
        assert_eq!(converted["content"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn anthropic_response_to_openai_chat_emits_cache_read_as_cached_tokens() {
        let converted = anthropic_response_to_openai_chat(
            &json!({
                "id": "msg_123",
                "content": [{ "type": "text", "text": "hello" }],
                "stop_reason": "end_turn",
                "usage": {
                    "input_tokens": 11,
                    "output_tokens": 7,
                    "cache_read_input_tokens": 3,
                    "cache_creation_input_tokens": 2
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["prompt_tokens"], json!(16));
        assert_eq!(converted["usage"]["cached_tokens"], 3);
        assert_eq!(
            converted["usage"]["prompt_tokens_details"]["cached_tokens"],
            json!(3)
        );
    }

    #[test]
    fn anthropic_response_to_openai_chat_preserves_reasoning_content() {
        let converted = anthropic_response_to_openai_chat(
            &json!({
                "content": [
                    { "type": "thinking", "thinking": "considering options" },
                    { "type": "text", "text": "hello" }
                ],
                "usage": { "input_tokens": 5, "output_tokens": 2 }
            }),
            "test-model",
        );

        assert_eq!(
            converted["choices"][0]["message"]["reasoning_content"].as_str(),
            Some("considering options")
        );
    }

    #[test]
    fn anthropic_response_to_openai_response_emits_cache_read_as_cached_tokens() {
        let converted = anthropic_response_to_openai_response(
            &json!({
                "id": "msg_123",
                "content": [{ "type": "text", "text": "hello" }],
                "stop_reason": "end_turn",
                "usage": {
                    "input_tokens": 11,
                    "output_tokens": 7,
                    "cache_read_input_tokens": 3,
                    "cache_creation_input_tokens": 2
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["input_tokens"], json!(16));
        assert_eq!(converted["usage"]["cached_tokens"], 3);
        assert_eq!(
            converted["usage"]["input_tokens_details"]["cached_tokens"],
            json!(3)
        );
    }

    #[test]
    fn anthropic_response_to_openai_response_preserves_reasoning_content() {
        let converted = anthropic_response_to_openai_response(
            &json!({
                "content": [
                    { "type": "thinking", "thinking": "considering options" },
                    { "type": "text", "text": "hello" }
                ],
                "usage": { "input_tokens": 5, "output_tokens": 2 }
            }),
            "test-model",
        );

        assert_eq!(
            converted["reasoning_content"].as_str(),
            Some("considering options")
        );
        // Responses uses `created_at`, not Chat Completions' `created`.
        assert!(converted["created_at"].is_i64());
        assert!(converted.get("created").is_none());
    }

    #[test]
    fn anthropic_response_to_openai_response_preserves_block_order() {
        let converted = anthropic_response_to_openai_response(
            &json!({
                "id": "msg_multi",
                "content": [
                    { "type": "thinking", "thinking": "plan-a" },
                    { "type": "text", "text": "hello " },
                    { "type": "thinking", "thinking": "plan-b" },
                    { "type": "text", "text": "world" }
                ],
                "usage": { "input_tokens": 5, "output_tokens": 2 }
            }),
            "test-model",
        );

        let types: Vec<&str> = converted["output"]
            .as_array()
            .expect("output array")
            .iter()
            .map(|item| item["type"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(types, vec!["reasoning", "message", "reasoning", "message"]);
        assert_eq!(converted["output"][1]["content"][0]["text"], "hello ");
        assert_eq!(converted["output"][3]["content"][0]["text"], "world");
        assert_eq!(converted["output_text"], "hello world");
        assert_eq!(converted["reasoning_content"], "plan-aplan-b");
    }

    #[test]
    fn anthropic_response_to_openai_response_emits_function_call_items() {
        let converted = anthropic_response_to_openai_response(
            &json!({
                "id": "msg_tool",
                "content": [{
                    "type": "tool_use",
                    "id": "tool_1",
                    "name": "weather",
                    "input": { "city": "Paris" }
                }],
                "stop_reason": "tool_use",
                "usage": {
                    "input_tokens": 9,
                    "output_tokens": 2
                }
            }),
            "test-model",
        );

        assert_eq!(
            converted["output"][0]["type"].as_str(),
            Some("function_call")
        );
        assert_eq!(converted["output"][0]["call_id"].as_str(), Some("tool_1"));
        assert_eq!(
            converted["output"][0]["arguments"].as_str(),
            Some("{\"city\":\"Paris\"}")
        );
        assert_eq!(converted["output"][0]["status"].as_str(), Some("completed"));
        // Tool calls are output items, never message content parts.
        assert!(converted["output"][0].get("content").is_none());
        assert_eq!(converted["status"].as_str(), Some("completed"));
    }

    #[test]
    fn openai_responses_response_to_anthropic_parses_function_call_arguments() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_tool",
                "status": "requires_action",
                "output": [{
                    "id": "out_1",
                    "type": "output_message",
                    "role": "assistant",
                    "content": [{
                        "type": "function_call",
                        "id": "call_1",
                        "call_id": "call_1",
                        "name": "weather",
                        "arguments": "{\"city\":\"Paris\"}"
                    }]
                }],
                "usage": {
                    "input_tokens": 8,
                    "output_tokens": 1
                }
            }),
            "test-model",
        );

        assert_eq!(converted["content"][0]["type"].as_str(), Some("tool_use"));
        assert_eq!(converted["content"][0]["id"].as_str(), Some("call_1"));
        assert_eq!(converted["content"][0]["name"].as_str(), Some("weather"));
        assert_eq!(converted["content"][0]["input"], json!({ "city": "Paris" }));
        assert_eq!(converted["stop_reason"].as_str(), Some("tool_use"));
    }

    #[test]
    fn openai_responses_response_to_anthropic_maps_top_level_function_call_when_completed() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_tool",
                "status": "completed",
                "output": [{
                    "id": "call_1",
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "weather",
                    "arguments": "{\"city\":\"Paris\"}"
                }],
                "usage": {
                    "input_tokens": 8,
                    "output_tokens": 1
                }
            }),
            "test-model",
        );

        assert_eq!(converted["content"][0]["type"].as_str(), Some("tool_use"));
        assert_eq!(converted["content"][0]["id"].as_str(), Some("call_1"));
        assert_eq!(converted["content"][0]["name"].as_str(), Some("weather"));
        assert_eq!(converted["content"][0]["input"], json!({ "city": "Paris" }));
        assert_eq!(converted["stop_reason"].as_str(), Some("tool_use"));
    }

    #[test]
    fn openai_responses_response_to_anthropic_places_reasoning_before_text() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_reasoning",
                "status": "completed",
                "output": [
                    {
                        "id": "rs_1",
                        "type": "reasoning",
                        "summary": [{ "type": "summary_text", "text": "considering options" }]
                    },
                    {
                        "id": "out_1",
                        "type": "output_message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": "done" }]
                    }
                ],
                "usage": {
                    "input_tokens": 8,
                    "output_tokens": 1
                }
            }),
            "test-model",
        );

        assert_eq!(converted["content"][0]["type"].as_str(), Some("thinking"));
        assert_eq!(
            converted["content"][0]["thinking"].as_str(),
            Some("considering options")
        );
        assert_eq!(converted["content"][1]["type"].as_str(), Some("text"));
        assert_eq!(converted["content"][1]["text"].as_str(), Some("done"));
    }

    #[test]
    fn openai_responses_response_to_anthropic_keeps_tool_input_as_object() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_tool",
                "status": "requires_action",
                "output": [{
                    "id": "out_1",
                    "type": "output_message",
                    "role": "assistant",
                    "content": [
                        {
                            "type": "function_call",
                            "id": "call_empty",
                            "call_id": "call_empty",
                            "name": "Noop",
                            "arguments": ""
                        },
                        {
                            "type": "function_call",
                            "id": "call_bad",
                            "call_id": "call_bad",
                            "name": "Bash",
                            "arguments": "{\"command\":\"git status\""
                        },
                        {
                            "type": "function_call",
                            "id": "call_array",
                            "call_id": "call_array",
                            "name": "List",
                            "arguments": "[\"git\", \"status\"]"
                        }
                    ]
                }]
            }),
            "test-model",
        );

        assert_eq!(converted["content"][0]["input"], json!({}));
        assert_eq!(
            converted["content"][1]["input"],
            json!({ "_raw": "{\"command\":\"git status\"" })
        );
        assert_eq!(
            converted["content"][2]["input"],
            json!({ "_raw": "[\"git\", \"status\"]" })
        );
    }

    #[test]
    fn openai_responses_response_to_anthropic_normalizes_tool_use_input_values() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_tool_input",
                "status": "requires_action",
                "output": [{
                    "id": "out_1",
                    "type": "output_message",
                    "role": "assistant",
                    "content": [
                        {
                            "type": "tool_use",
                            "id": "call_obj",
                            "name": "ObjectInput",
                            "input": { "command": "git status" }
                        },
                        {
                            "type": "tool_use",
                            "id": "call_empty",
                            "name": "EmptyInput",
                            "input": "   "
                        },
                        {
                            "type": "tool_use",
                            "id": "call_bad",
                            "name": "BadInput",
                            "input": "{\"command\":\"git status\""
                        },
                        {
                            "type": "tool_use",
                            "id": "call_array",
                            "name": "ArrayInput",
                            "input": ["git", "status"]
                        },
                        {
                            "type": "tool_use",
                            "id": "call_null",
                            "name": "NullInput",
                            "input": null
                        }
                    ]
                }]
            }),
            "test-model",
        );

        assert_eq!(
            converted["content"][0]["input"],
            json!({ "command": "git status" })
        );
        assert_eq!(converted["content"][1]["input"], json!({}));
        assert_eq!(
            converted["content"][2]["input"],
            json!({ "_raw": "{\"command\":\"git status\"" })
        );
        assert_eq!(
            converted["content"][3]["input"],
            json!({ "_raw": ["git", "status"] })
        );
        assert_eq!(converted["content"][4]["input"], json!({}));
    }

    #[test]
    fn openai_responses_response_to_anthropic_rebuilds_anthropic_input_tokens_from_total() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_123",
                "status": "completed",
                "output": [{
                    "id": "out_1",
                    "type": "output_message",
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": "hello"
                    }]
                }],
                "usage": {
                    "input_tokens": 12,
                    "output_tokens": 4,
                    "cache_read_tokens": 4,
                    "cache_creation_tokens": 3
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["input_tokens"], json!(5));
        assert_eq!(converted["usage"]["cache_read_input_tokens"], json!(4));
        assert_eq!(converted["usage"]["cache_creation_input_tokens"], json!(3));
    }

    #[test]
    fn openai_responses_response_to_anthropic_preserves_nested_cache_write_usage() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_cache_write",
                "status": "completed",
                "output": [{
                    "id": "out_1",
                    "type": "output_message",
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": "hello"
                    }]
                }],
                "usage": {
                    "input_tokens": 5021,
                    "output_tokens": 5,
                    "input_tokens_details": {
                        "cached_tokens": 0,
                        "cache_write_tokens": 5018,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 5018,
                            "ttl_12h_tokens": 0
                        }
                    }
                }
            }),
            "test-model",
        );

        assert_eq!(converted["usage"]["input_tokens"], json!(3));
        assert_eq!(
            converted["usage"]["cache_creation_input_tokens"],
            json!(5018)
        );
        assert_eq!(converted["usage"]["output_tokens"], json!(5));
    }

    #[test]
    fn openai_responses_response_to_anthropic_preserves_refusal_blocks() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_refusal",
                "status": "completed",
                "output": [{
                    "id": "msg_1",
                    "type": "message",
                    "role": "assistant",
                    "content": [{
                        "type": "refusal",
                        "refusal": "I can't comply with that request."
                    }]
                }],
                "usage": {
                    "input_tokens": 6,
                    "output_tokens": 2
                }
            }),
            "test-model",
        );

        assert_eq!(
            converted["content"][0]["text"],
            json!("I can't comply with that request.")
        );
        assert_eq!(converted["stop_reason"], json!("refusal"));
    }

    #[test]
    fn openai_responses_response_to_anthropic_preserves_multimodal_content() {
        let converted = openai_responses_response_to_anthropic(
            &json!({
                "id": "resp_multimodal",
                "status": "completed",
                "output": [{
                    "id": "out_1",
                    "type": "output_message",
                    "role": "assistant",
                    "content": [
                        { "type": "output_text", "text": "see outputs" },
                        {
                            "type": "input_image",
                            "image_url": "https://example.com/cat.png"
                        },
                        {
                            "type": "input_file",
                            "file_url": "https://example.com/spec.pdf",
                            "filename": "spec.pdf"
                        }
                    ]
                }]
            }),
            "test-model",
        );

        assert_eq!(converted["content"][0]["type"].as_str(), Some("text"));
        assert_eq!(converted["content"][1]["type"].as_str(), Some("image"));
        assert_eq!(
            converted["content"][1]["source"]["url"].as_str(),
            Some("https://example.com/cat.png")
        );
        assert_eq!(converted["content"][2]["type"].as_str(), Some("document"));
        assert_eq!(
            converted["content"][2]["source"]["url"].as_str(),
            Some("https://example.com/spec.pdf")
        );
        assert_eq!(converted["content"][2]["title"].as_str(), Some("spec.pdf"));
    }

    #[test]
    fn normalize_openai_request_for_target_fixes_metadata_and_reasoning_sampling() {
        let mut body = json!({
            "model": "gpt-5.2",
            "reasoning": { "effort": "high" },
            "temperature": 0.7,
            "top_p": 0.9,
            "metadata": {
                "user_id": "u-1",
                "retries": 3,
                "enabled": true,
                "nested": { "drop": true },
                "": "drop-empty-key"
            }
        });

        normalize_openai_request_for_target(
            &mut body,
            "gpt-5.2",
            ProviderProtocol::OpenAiResponses,
            OpenAiTargetPolicy::Official,
        );

        assert!(body.get("temperature").is_none());
        assert!(body.get("top_p").is_none());
        assert_eq!(
            body["metadata"],
            json!({ "user_id": "u-1", "retries": "3", "enabled": "true" })
        );

        // Anthropic-target traffic keeps its metadata untouched.
        let mut anthropic = json!({
            "model": "claude-sonnet-4-5",
            "metadata": { "user_id": 42, "nested": { "keep": true } }
        });
        normalize_openai_request_for_target(
            &mut anthropic,
            "claude-sonnet-4-5",
            ProviderProtocol::AnthropicMessages,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(
            anthropic["metadata"],
            json!({ "user_id": 42, "nested": { "keep": true } })
        );

        // Gemini-target traffic (native passthrough) is left untouched too.
        let mut gemini = json!({
            "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }],
            "metadata": { "nested": { "keep": true } },
            "temperature": 0.7
        });
        let original = gemini.clone();
        normalize_openai_request_for_target(
            &mut gemini,
            "gemini-2.5-pro",
            ProviderProtocol::Gemini,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(gemini, original);
    }

    #[test]
    fn normalize_openai_request_for_target_drops_sampling_for_reasoning_model() {
        // No explicit reasoning field: the model capability alone means fixed
        // sampling would be rejected upstream.
        let mut body = json!({
            "model": "gpt-5.2",
            "temperature": 0.2,
            "top_p": 0.8,
            "presence_penalty": 0.1,
            "frequency_penalty": 0.1,
            "logit_bias": { "50256": -100 },
            "logprobs": true,
            "top_logprobs": 3
        });
        normalize_openai_request_for_target(
            &mut body,
            "gpt-5.2",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::Official,
        );
        for key in [
            "temperature",
            "top_p",
            "presence_penalty",
            "frequency_penalty",
            "logit_bias",
            "logprobs",
            "top_logprobs",
        ] {
            assert!(body.get(key).is_none(), "{key} must be dropped");
        }
    }

    #[test]
    fn normalize_openai_request_for_target_keeps_sampling_when_reasoning_disabled() {
        // `effort: "none"` is an explicit opt-out, so sampling is meaningful.
        let mut nested = json!({
            "model": "gpt-5.2",
            "reasoning": { "effort": "none" },
            "temperature": 0.2,
            "top_p": 0.8
        });
        normalize_openai_request_for_target(
            &mut nested,
            "gpt-5.2",
            ProviderProtocol::OpenAiResponses,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(nested["temperature"], json!(0.2));
        assert_eq!(nested["top_p"], json!(0.8));

        let mut flat = json!({
            "model": "gpt-5.2",
            "reasoning_effort": "none",
            "temperature": 0.3
        });
        normalize_openai_request_for_target(
            &mut flat,
            "gpt-5.2",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(flat["temperature"], json!(0.3));
    }

    #[test]
    fn normalize_openai_request_for_target_keeps_sampling_for_non_reasoning_model() {
        let mut body = json!({
            "model": "gpt-4.1",
            "reasoning": { "effort": "high" },
            "temperature": 0.2,
            "top_p": 0.8
        });
        normalize_openai_request_for_target(
            &mut body,
            "gpt-4.1",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(body["temperature"], json!(0.2));
        assert_eq!(body["top_p"], json!(0.8));
    }

    fn normalized_openai_body(
        body: Value,
        model: &str,
        protocol: ProviderProtocol,
        policy: OpenAiTargetPolicy,
    ) -> Value {
        let mut body = body;
        normalize_openai_request_for_target(&mut body, model, protocol, policy);
        body
    }

    #[test]
    fn anthropic_thinking_preserves_high_effort_levels_for_conversion() {
        // The converter emits the requested level verbatim; clamping to the
        // target ladder is the capability pass's job because the target model
        // is not known at conversion time.
        let max = anthropic_request_to_openai_response(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "thinking": { "type": "enabled", "effort": "max" }
        }));
        assert_eq!(max["reasoning"]["effort"], json!("max"));
        assert_eq!(max["reasoning"]["summary"], json!("auto"));

        let xhigh = anthropic_request_to_openai_response(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "output_config": { "effort": "xhigh" }
        }));
        assert_eq!(xhigh["reasoning"]["effort"], json!("xhigh"));
    }

    #[test]
    fn anthropic_thinking_disabled_does_not_emit_reasoning() {
        let converted = anthropic_request_to_openai_response(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "thinking": { "type": "disabled" }
        }));
        assert!(converted.get("reasoning").is_none());
    }

    #[test]
    fn normalize_gpt_6_2_astra_keeps_supported_efforts() {
        for effort in ["low", "medium", "high", "xhigh", "max"] {
            let body = normalized_openai_body(
                json!({
                    "model": "gpt-6.2-astra",
                    "reasoning": { "effort": effort, "summary": "detailed" }
                }),
                "gpt-6.2-astra",
                ProviderProtocol::OpenAiResponses,
                OpenAiTargetPolicy::Official,
            );
            assert_eq!(
                body["reasoning"]["effort"],
                json!(effort),
                "effort {effort} must survive for GPT-6.2 Astra"
            );
            assert_eq!(body["reasoning"]["summary"], json!("detailed"));
        }
    }

    #[test]
    fn normalize_gpt_6_2_minimal_clamps_to_low() {
        for model in [
            "gpt-6.2-astra",
            "gpt-6.2-sol",
            "gpt-6.2-sol-2026-01",
            "openai/gpt-6.2-astra-2026-05",
        ] {
            let body = normalized_openai_body(
                json!({ "reasoning_effort": "minimal", "temperature": 0.5 }),
                model,
                ProviderProtocol::OpenAiChatCompletions,
                OpenAiTargetPolicy::Official,
            );
            assert_eq!(body["reasoning_effort"], json!("low"), "{model}");
            assert!(body.get("temperature").is_none(), "{model}");
        }
    }

    #[test]
    fn normalize_gpt_6_2_drops_unsupported_none_instead_of_sending_it() {
        let body = normalized_openai_body(
            json!({
                "reasoning": { "effort": "none" },
                "reasoning_effort": "none",
                "temperature": 0.2
            }),
            "gpt-6.2-astra",
            ProviderProtocol::OpenAiResponses,
            OpenAiTargetPolicy::Official,
        );
        assert!(body.get("reasoning").is_none());
        assert!(body.get("reasoning_effort").is_none());
        // Omitting `none` falls back to the model default (reasoning on), so
        // fixed sampling is still incompatible.
        assert!(body.get("temperature").is_none());
    }

    #[test]
    fn normalize_gpt_6_1_terra_and_gpt_6_luna_keep_full_ladder() {
        for model in ["gpt-6.1-terra", "gpt-6.1-terra-2026-03", "gpt-6-luna"] {
            for effort in ["none", "low", "medium", "high", "xhigh", "max"] {
                let body = normalized_openai_body(
                    json!({ "reasoning": { "effort": effort } }),
                    model,
                    ProviderProtocol::OpenAiResponses,
                    OpenAiTargetPolicy::Official,
                );
                assert_eq!(body["reasoning"]["effort"], json!(effort), "{model}");
            }
            // `none` disables reasoning, so sampling parameters are valid.
            let nested = normalized_openai_body(
                json!({ "reasoning": { "effort": "none" }, "temperature": 0.2 }),
                model,
                ProviderProtocol::OpenAiResponses,
                OpenAiTargetPolicy::Official,
            );
            assert_eq!(nested["temperature"], json!(0.2), "{model}");
            let flat = normalized_openai_body(
                json!({ "reasoning_effort": "none", "temperature": 0.2 }),
                model,
                ProviderProtocol::OpenAiChatCompletions,
                OpenAiTargetPolicy::Official,
            );
            assert_eq!(flat["temperature"], json!(0.2), "{model}");
        }
    }

    #[test]
    fn normalize_gpt_6_chat_completions_clamps_max_to_xhigh() {
        for model in [
            "gpt-6.2-astra",
            "gpt-6.2-sol",
            "gpt-6.1-terra",
            "gpt-6-luna",
        ] {
            let body = normalized_openai_body(
                json!({ "reasoning_effort": "max" }),
                model,
                ProviderProtocol::OpenAiChatCompletions,
                OpenAiTargetPolicy::Official,
            );
            assert_eq!(body["reasoning_effort"], json!("xhigh"), "{model}");
        }
        // Responses accepts `max` for the same models.
        let responses = normalized_openai_body(
            json!({ "reasoning": { "effort": "max" } }),
            "gpt-6.2-astra",
            ProviderProtocol::OpenAiResponses,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(responses["reasoning"]["effort"], json!("max"));
    }

    #[test]
    fn normalize_chat_completions_renames_max_tokens_for_reasoning_models() {
        let body = normalized_openai_body(
            json!({ "max_tokens": 256, "reasoning_effort": "low" }),
            "gpt-6.2-astra",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(body["max_completion_tokens"], json!(256));
        assert!(body.get("max_tokens").is_none());

        // Non-reasoning models keep the historical field name.
        let plain = normalized_openai_body(
            json!({ "max_tokens": 256 }),
            "gpt-4.1",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(plain["max_tokens"], json!(256));
        assert!(plain.get("max_completion_tokens").is_none());

        // Third-party native bodies are untouched.
        let passthrough = normalized_openai_body(
            json!({ "max_tokens": 256 }),
            "gpt-6.2-astra",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::NativePassthrough,
        );
        assert_eq!(passthrough["max_tokens"], json!(256));
        assert!(passthrough.get("max_completion_tokens").is_none());
    }

    #[test]
    fn normalize_drops_reasoning_for_known_non_reasoning_models() {
        let body = normalized_openai_body(
            json!({ "reasoning_effort": "medium" }),
            "gpt-4.1",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::Official,
        );
        assert!(body.get("reasoning_effort").is_none());

        // Reasoning targets keep it.
        let reasoning = normalized_openai_body(
            json!({ "reasoning_effort": "medium" }),
            "gpt-6.2-astra",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(reasoning["reasoning_effort"], json!("medium"));

        // Third-party native passthrough is never rewritten.
        let passthrough = normalized_openai_body(
            json!({ "reasoning_effort": "medium" }),
            "gpt-4.1",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::NativePassthrough,
        );
        assert_eq!(passthrough["reasoning_effort"], json!("medium"));
    }

    #[test]
    fn normalize_legacy_reasoning_models_clamp_xhigh_and_max_to_high() {
        for model in ["o3", "o4-mini", "gpt-5.2", "gpt-6"] {
            for effort in ["xhigh", "max"] {
                let body = normalized_openai_body(
                    json!({ "reasoning": { "effort": effort } }),
                    model,
                    ProviderProtocol::OpenAiResponses,
                    OpenAiTargetPolicy::Official,
                );
                assert_eq!(
                    body["reasoning"]["effort"],
                    json!("high"),
                    "{model} {effort}"
                );
            }
        }
        // `minimal` belongs to the legacy ladder and passes through.
        let body = normalized_openai_body(
            json!({ "reasoning_effort": "minimal" }),
            "o3",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(body["reasoning_effort"], json!("minimal"));
    }

    #[test]
    fn normalize_official_responses_removes_logprobs_include_entries() {
        let body = normalized_openai_body(
            json!({
                "reasoning": { "effort": "high" },
                "include": [
                    "reasoning.encrypted_content",
                    "message.output_text.logprobs"
                ],
                "temperature": 0.4
            }),
            "gpt-5.2",
            ProviderProtocol::OpenAiResponses,
            OpenAiTargetPolicy::Official,
        );
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert!(body.get("temperature").is_none());
    }

    #[test]
    fn normalize_third_party_native_passthrough_is_not_rewritten() {
        let body = normalized_openai_body(
            json!({
                "reasoning": { "effort": "max" },
                "reasoning_effort": "minimal",
                "temperature": 0.2,
                "top_p": 0.8
            }),
            "gpt-6.2-astra",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::NativePassthrough,
        );
        assert_eq!(body["reasoning"]["effort"], json!("max"));
        assert_eq!(body["reasoning_effort"], json!("minimal"));
        assert_eq!(body["temperature"], json!(0.2));
        assert_eq!(body["top_p"], json!(0.8));
    }

    #[test]
    fn normalize_converted_third_party_applies_capability_ladder() {
        let gpt62 = normalized_openai_body(
            json!({ "reasoning": { "effort": "xhigh" }, "temperature": 0.2 }),
            "gpt-6.2-sol",
            ProviderProtocol::OpenAiResponses,
            OpenAiTargetPolicy::Converted,
        );
        assert_eq!(gpt62["reasoning"]["effort"], json!("xhigh"));
        assert!(gpt62.get("temperature").is_none());

        let legacy = normalized_openai_body(
            json!({ "reasoning_effort": "max", "temperature": 0.2 }),
            "gpt-5.2",
            ProviderProtocol::OpenAiChatCompletions,
            OpenAiTargetPolicy::Converted,
        );
        assert_eq!(legacy["reasoning_effort"], json!("high"));
        assert!(legacy.get("temperature").is_none());
    }
}
