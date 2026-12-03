//! Token estimation shared by routing and the Anthropic `count_tokens`
//! endpoint.
//!
//! The two callers need the same *semantics* — visible text, tool schema and
//! history bytes, media attachments, and opaque reasoning state — but keep
//! different safety margins: routing uses a coarser divisor (4 bytes/token)
//! and no structural overhead, while `count_tokens` uses 3 bytes/token plus
//! per-container overhead to stay conservative for client compaction.
//!
//! Opaque `ccgw-r1.`/`ccgw-r2.` reasoning envelopes are *transport* state, not
//! natural-language input. Counting their Base64/HMAC bytes as text makes a
//! long tool session look several times larger than it is (30 × 10 KiB
//! signatures alone clear the default 60K long-context threshold). This module
//! therefore recognizes only well-formed gateway envelopes in the two legal
//! Anthropic block positions (`thinking.signature`, `redacted_thinking.data`)
//! and in native Responses `reasoning.encrypted_content` items, then charges
//! the visible summary plus a bounded estimate for the opaque ciphertext.
//!
//! The estimate never authenticates anything: the conversion path still
//! verifies the HMAC and scope before replay. A malformed or foreign signature
//! is counted as ordinary text, so prefixing `ccgw-r2.` cannot buy a discount.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Map, Value};

use crate::convert::{REASONING_SIGNATURE_PREFIX, REASONING_SIGNATURE_PREFIX_V2};

/// A screenshot costs roughly this many tokens regardless of Base64 size.
const IMAGE_TOKENS: usize = 1_600;
/// Base64 PDFs scale with decoded size (~50 bytes per output token).
const DOCUMENT_TOKENS_MIN: usize = 2_000;
const DOCUMENT_TOKENS_MAX: usize = 1_000_000;
/// Base64 ciphertext is not natural text. Treat four ciphertext bytes as one
/// token, capped per reasoning item so a pathological envelope cannot dominate
/// the estimate; the visible summary is charged separately.
const OPAQUE_CIPHERTEXT_BYTES_PER_TOKEN: usize = 4;
const MAX_OPAQUE_TOKENS_PER_ITEM: usize = 4_096;
/// Fixed per-envelope metadata (scope, item id, JSON framing).
const REASONING_ENVELOPE_OVERHEAD: usize = 32;
/// Above this size an envelope is counted as text rather than decoded during
/// estimation (request body limits still apply independently).
const MAX_ENVELOPE_DECODE_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Copy)]
pub struct TokenEstimateOptions {
    text_divisor: usize,
    structural_overhead: bool,
}

impl TokenEstimateOptions {
    /// Conservative estimate for the `count_tokens` API: 3 bytes/token plus
    /// per-container overhead.
    pub const fn count_tokens() -> Self {
        Self {
            text_divisor: 3,
            structural_overhead: true,
        }
    }

    /// Coarser estimate used only for the long-context routing threshold.
    pub const fn routing() -> Self {
        Self {
            text_divisor: 4,
            structural_overhead: false,
        }
    }
}

pub fn estimate_request_tokens(body: &Value, options: TokenEstimateOptions) -> usize {
    Estimator { options }.walk(body)
}

struct Estimator {
    options: TokenEstimateOptions,
}

impl Estimator {
    fn text_tokens(&self, text: &str) -> usize {
        text.len().div_ceil(self.options.text_divisor).max(1)
    }

    fn entry_cost(&self, key: &str, value: &Value) -> usize {
        let value_cost = self.walk(value);
        if self.options.structural_overhead {
            self.text_tokens(key) + value_cost + 2
        } else {
            value_cost
        }
    }

    fn object_overhead(&self) -> usize {
        if self.options.structural_overhead {
            2
        } else {
            0
        }
    }

    fn walk(&self, value: &Value) -> usize {
        match value {
            Value::Null => 0,
            Value::Bool(_) => 1,
            Value::Number(_) => 2,
            Value::String(text) => self.text_tokens(text),
            Value::Array(values) => {
                let items = values.iter().map(|value| self.walk(value)).sum::<usize>();
                if self.options.structural_overhead {
                    items + values.len() + 2
                } else {
                    items
                }
            }
            Value::Object(map) => self.walk_object(map),
        }
    }

    fn walk_object(&self, map: &Map<String, Value>) -> usize {
        let block_type = map.get("type").and_then(Value::as_str);
        match block_type {
            Some("image") | Some("document") => self.walk_attachment(map, block_type),
            Some("thinking") if map.contains_key("signature") => {
                self.walk_with_opaque_field(map, "signature")
            }
            Some("redacted_thinking") if map.contains_key("data") => {
                self.walk_with_opaque_field(map, "data")
            }
            // Native Responses reasoning items carry the same opaque state.
            Some("reasoning") if map.get("encrypted_content").is_some() => {
                self.walk_with_opaque_field(map, "encrypted_content")
            }
            _ => {
                let entries = map
                    .iter()
                    .map(|(key, value)| self.entry_cost(key, value))
                    .sum::<usize>();
                entries + self.object_overhead()
            }
        }
    }

    /// Media blocks keep their payload out of the text estimate. This mirrors
    /// the attachment rules previously duplicated in the server and routing
    /// estimators.
    fn walk_attachment(&self, map: &Map<String, Value>, block_type: Option<&str>) -> usize {
        let source = map.get("source");
        let source_is_text = block_type == Some("document")
            && source
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str)
                == Some("text");
        let attachment_tokens = if block_type == Some("image") {
            IMAGE_TOKENS
        } else if source_is_text {
            source
                .and_then(|value| value.get("data"))
                .and_then(Value::as_str)
                .map(|data| self.text_tokens(data))
                .unwrap_or(DOCUMENT_TOKENS_MIN)
        } else {
            let bytes = source
                .and_then(|value| value.get("data"))
                .and_then(Value::as_str)
                .map(|data| data.len().saturating_mul(3) / 4)
                .unwrap_or(0);
            bytes
                .div_ceil(50)
                .clamp(DOCUMENT_TOKENS_MIN, DOCUMENT_TOKENS_MAX)
        };
        let entries = map
            .iter()
            .filter(|(key, _)| *key != "source")
            .map(|(key, value)| self.entry_cost(key, value))
            .sum::<usize>();
        attachment_tokens + entries + self.object_overhead()
    }

    /// Walk a reasoning block/item while replacing one opaque field with a
    /// bounded estimate. All other fields keep their normal cost.
    fn walk_with_opaque_field(&self, map: &Map<String, Value>, field: &str) -> usize {
        let entries = map
            .iter()
            .map(|(key, value)| {
                if key == field {
                    let tokens = value
                        .as_str()
                        .map(|text| self.opaque_field_tokens(text))
                        .unwrap_or_else(|| self.walk(value));
                    if self.options.structural_overhead {
                        self.text_tokens(key) + tokens + 2
                    } else {
                        tokens
                    }
                } else {
                    self.entry_cost(key, value)
                }
            })
            .sum::<usize>();
        entries + self.object_overhead()
    }

    fn opaque_field_tokens(&self, text: &str) -> usize {
        match decode_gateway_envelope(text) {
            Some(item) => {
                let summary_tokens = item
                    .get("summary")
                    .map(|summary| self.visible_text_tokens(summary))
                    .unwrap_or(0);
                let encrypted_tokens = item
                    .get("encrypted_content")
                    .and_then(Value::as_str)
                    .map(estimate_opaque_ciphertext)
                    .unwrap_or(1);
                summary_tokens + encrypted_tokens + REASONING_ENVELOPE_OVERHEAD
            }
            // Foreign, malformed, or oversized signatures stay conservative:
            // they are opaque to the gateway but might be large real context.
            None => self.text_tokens(text),
        }
    }

    /// Sum only string payloads (summary text), not JSON keys or ids.
    fn visible_text_tokens(&self, value: &Value) -> usize {
        match value {
            Value::String(text) => self.text_tokens(text),
            Value::Array(values) => values
                .iter()
                .map(|value| self.visible_text_tokens(value))
                .sum(),
            Value::Object(map) => map
                .values()
                .map(|value| self.visible_text_tokens(value))
                .sum(),
            _ => 0,
        }
    }
}

/// Decode a well-formed gateway envelope into its replay item. This is a
/// structural check only — HMAC/scope validation happens on the conversion
/// path, where the signing context is available.
fn decode_gateway_envelope(text: &str) -> Option<Value> {
    let text = text.trim();
    if text.len() > MAX_ENVELOPE_DECODE_BYTES {
        return None;
    }

    let payload = if let Some(encoded) = text.strip_prefix(REASONING_SIGNATURE_PREFIX_V2) {
        let (payload, mac) = encoded.split_once('.')?;
        // A v2 envelope always carries a 32-byte HMAC. Requiring the shape
        // keeps arbitrary `ccgw-r2.`-prefixed prose on the text path.
        if URL_SAFE_NO_PAD.decode(mac).ok()?.len() != 32 {
            return None;
        }
        decode_base64_json(payload)?
    } else if let Some(encoded) = text.strip_prefix(REASONING_SIGNATURE_PREFIX) {
        decode_base64_json(encoded)?
    } else {
        return None;
    };

    let version = payload.get("v").and_then(Value::as_u64);
    let expected = if text.starts_with(REASONING_SIGNATURE_PREFIX_V2) {
        2
    } else {
        1
    };
    if version != Some(expected) {
        return None;
    }
    let item = payload.get("item")?;
    item.get("encrypted_content")
        .and_then(Value::as_str)
        .filter(|encrypted| !encrypted.is_empty())?;
    Some(item.clone())
}

fn decode_base64_json(encoded: &str) -> Option<Value> {
    let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn estimate_opaque_ciphertext(encrypted: &str) -> usize {
    let ciphertext_bytes = encrypted.trim().len().saturating_mul(3) / 4;
    (ciphertext_bytes / OPAQUE_CIPHERTEXT_BYTES_PER_TOKEN).clamp(1, MAX_OPAQUE_TOKENS_PER_ITEM)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn envelope(encrypted_len: usize, summary: &str) -> String {
        let payload = json!({
            "v": 1,
            "item": {
                "type": "reasoning",
                "id": "rs_test",
                "encrypted_content": "A".repeat(encrypted_len),
                "summary": [{ "type": "summary_text", "text": summary }]
            }
        });
        format!(
            "{}{}",
            REASONING_SIGNATURE_PREFIX,
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap())
        )
    }

    /// Authenticated shape (`ccgw-r2.<payload>.<hmac>`). The estimator only
    /// checks structure and MAC length; HMAC verification belongs to replay.
    fn v2_envelope(encrypted_len: usize, summary: &str) -> String {
        let payload = json!({
            "v": 2,
            "scope": "provider\u{1f}model",
            "item": {
                "type": "reasoning",
                "id": "rs_test",
                "encrypted_content": "A".repeat(encrypted_len),
                "summary": [{ "type": "summary_text", "text": summary }]
            }
        });
        format!(
            "{}{}.{}",
            REASONING_SIGNATURE_PREFIX_V2,
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap()),
            URL_SAFE_NO_PAD.encode([0u8; 32])
        )
    }

    fn thinking_body(signature: String) -> Value {
        json!({
            "messages": [{
                "role": "assistant",
                "content": [
                    { "type": "thinking", "thinking": "consider", "signature": signature },
                    { "type": "text", "text": "answer" }
                ]
            }]
        })
    }

    #[test]
    fn authenticated_envelope_is_not_counted_as_base64_text() {
        let signature = envelope(8_000, "short summary");
        let body = thinking_body(signature.clone());
        let count_raw = signature.len().div_ceil(3);
        let routing_raw = signature.len() / 4 + 1;

        let count = estimate_request_tokens(&body, TokenEstimateOptions::count_tokens());
        let routing = estimate_request_tokens(&body, TokenEstimateOptions::routing());

        assert!(
            count < count_raw * 2 / 3,
            "count_tokens should stay well below the Base64 text cost: {count} vs {count_raw}"
        );
        assert!(
            routing < routing_raw * 2 / 3,
            "routing estimate should stay well below the Base64 text cost: {routing} vs {routing_raw}"
        );
        assert!(count > 100, "estimate must not collapse to zero: {count}");
    }

    #[test]
    fn thirty_large_envelopes_stay_below_default_long_context_threshold() {
        let messages: Vec<Value> = (0..30)
            .map(|_| {
                json!({
                    "role": "assistant",
                    "content": [{
                        "type": "thinking",
                        "thinking": "",
                        "signature": envelope(7_000, "")
                    }]
                })
            })
            .collect();
        let body = json!({ "messages": messages });

        let estimate = estimate_request_tokens(&body, TokenEstimateOptions::routing());
        assert!(
            estimate < 60_000,
            "opaque envelopes must not alone clear the default 60K threshold: {estimate}"
        );
    }

    #[test]
    fn malformed_or_foreign_signatures_count_as_text() {
        let junk = "x".repeat(9_000);
        for signature in [
            format!("{REASONING_SIGNATURE_PREFIX}{}", "not-base64"),
            format!("{REASONING_SIGNATURE_PREFIX_V2}eyJ2IjoxfQ.not-a-mac"),
            format!("{REASONING_SIGNATURE_PREFIX}eyJ2IjoyfQ"),
            "external-signature".to_string(),
            format!("ccgw-r2.{junk}"),
        ] {
            let body = thinking_body(signature.clone());
            let estimate = estimate_request_tokens(&body, TokenEstimateOptions::routing());
            assert!(
                estimate >= signature.len() / 4,
                "malformed/foreign signature must stay on the text path: {estimate}"
            );
        }
    }

    #[test]
    fn prefix_text_outside_reasoning_blocks_is_counted_as_text() {
        let text = format!("{}{}", REASONING_SIGNATURE_PREFIX, "A".repeat(9_000));
        let body = json!({ "messages": [{ "role": "user", "content": text }] });
        let estimate = estimate_request_tokens(&body, TokenEstimateOptions::routing());
        assert!(
            estimate >= 2_000,
            "envelope-looking text outside thinking blocks is still prompt text: {estimate}"
        );
    }

    #[test]
    fn images_are_charged_once_not_by_base64_size() {
        let body = json!({
            "messages": [{
                "role": "user",
                "content": [{
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": "image/png",
                        "data": "A".repeat(600_000)
                    }
                }]
            }]
        });
        let estimate = estimate_request_tokens(&body, TokenEstimateOptions::count_tokens());
        assert!(
            estimate < 10_000,
            "image must not scale with Base64: {estimate}"
        );
        assert!(
            estimate >= IMAGE_TOKENS,
            "image still carries a real attachment cost: {estimate}"
        );
    }

    #[test]
    fn native_reasoning_items_use_the_bounded_estimate() {
        let body = json!({
            "input": [{
                "type": "reasoning",
                "encrypted_content": "A".repeat(8_000),
                "summary": [{ "type": "summary_text", "text": "brief" }]
            }]
        });
        let estimate = estimate_request_tokens(&body, TokenEstimateOptions::routing());
        assert!(
            estimate < 3_000,
            "opaque native reasoning item must not be charged as Base64 text: {estimate}"
        );
    }

    #[test]
    fn authenticated_v2_envelope_uses_the_bounded_estimate() {
        let signature = v2_envelope(8_000, "short summary");
        let body = thinking_body(signature.clone());
        let raw_text = signature.len().div_ceil(3);

        let count = estimate_request_tokens(&body, TokenEstimateOptions::count_tokens());
        let routing = estimate_request_tokens(&body, TokenEstimateOptions::routing());

        assert!(
            count < raw_text * 2 / 3,
            "authenticated envelope must not be charged as Base64 text: {count} vs {raw_text}"
        );
        assert!(
            routing < (signature.len() / 4 + 1) * 2 / 3,
            "routing estimate must also recognize authenticated envelopes"
        );
    }

    #[test]
    fn redacted_thinking_envelopes_use_the_bounded_estimate() {
        let body = json!({
            "messages": [{
                "role": "assistant",
                "content": [{
                    "type": "redacted_thinking",
                    "data": envelope(8_000, "")
                }]
            }]
        });
        let estimate = estimate_request_tokens(&body, TokenEstimateOptions::count_tokens());
        assert!(
            estimate < 3_000,
            "redacted_thinking envelope must not be charged as Base64 text: {estimate}"
        );
        assert!(estimate > 100, "opaque reasoning still costs something");
    }

    #[test]
    fn envelope_turns_scale_with_context_not_wire_bytes() {
        // 1 / 10 / 30 turns with the same opaque payload size. Wire bytes grow
        // linearly with the envelope, but the estimate must stay bounded by
        // the visible text plus the per-item ciphertext allowance.
        let estimate = |turns: usize| {
            let messages: Vec<Value> = (0..turns)
                .map(|_| {
                    json!({
                        "role": "assistant",
                        "content": [{
                            "type": "thinking",
                            "thinking": "visible reasoning",
                            "signature": envelope(7_000, "brief")
                        }, {
                            "type": "text",
                            "text": "visible answer"
                        }]
                    })
                })
                .collect();
            estimate_request_tokens(
                &json!({ "messages": messages }),
                TokenEstimateOptions::routing(),
            )
        };

        let one = estimate(1);
        let ten = estimate(10);
        let thirty = estimate(30);

        assert!(one > 0, "estimate must not collapse to zero");
        assert!(
            ten >= one && ten <= one * 12,
            "10-turn growth must stay proportional: {one} -> {ten}"
        );
        assert!(
            thirty < 60_000,
            "30 opaque turns must not alone clear the default threshold: {thirty}"
        );
        assert!(
            thirty <= one * 35,
            "growth must follow turn count, not decoded wire bytes: {one} -> {thirty}"
        );
    }

    #[test]
    fn plain_long_text_estimate_is_not_affected_by_envelope_handling() {
        let text = "x".repeat(40_000);
        let body = json!({ "messages": [{ "role": "user", "content": text }] });

        let routing = estimate_request_tokens(&body, TokenEstimateOptions::routing());
        let count = estimate_request_tokens(&body, TokenEstimateOptions::count_tokens());

        // 40,000 bytes at the documented divisors, plus small structure cost.
        assert!(
            (10_000..=10_100).contains(&routing),
            "routing estimate changed for plain text: {routing}"
        );
        assert!(
            (13_300..=13_400).contains(&count),
            "count_tokens estimate changed for plain text: {count}"
        );
    }
}
