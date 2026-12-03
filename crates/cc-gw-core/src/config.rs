use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 4100;
pub const DEFAULT_HTTPS_PORT: u16 = 4443;
pub const DEFAULT_BODY_LIMIT: u64 = 10 * 1024 * 1024;

/// Placeholder returned to the admin console in place of a stored credential.
/// It is a write-only sentinel: clients may echo it back (the server merges
/// the stored value), but it is never persisted or sent upstream. Any
/// credential equal to this string is treated as "not provided".
pub const REDACTED_SECRET: &str = "__CC_GW_REDACTED__";

/// True when `value` is the redaction sentinel (whitespace tolerated).
pub fn is_redacted_secret(value: &str) -> bool {
    value.trim() == REDACTED_SECRET
}

/// Header names whose values are credentials. Extra headers with these names
/// are redacted on read and preserved on write when the incoming value is
/// omitted, blank, or the redaction sentinel.
pub fn is_sensitive_header_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower == "authorization"
        || lower == "proxy-authorization"
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("api-key")
        || lower.contains("apikey")
        || lower.contains("password")
        || lower.contains("credential")
}

#[derive(Debug, Clone)]
pub struct GatewayPaths {
    pub home_dir: PathBuf,
    pub config_path: PathBuf,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub log_dir: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderModelConfig {
    pub id: String,
    pub label: Option<String>,
    pub non_stream_via_stream: Option<bool>,
    /// Ordered backends backing this model. Only meaningful (and only valid)
    /// on models of `aggregate` providers — array order = failover priority.
    pub members: Option<Vec<AggregateMemberConfig>>,
    /// Failover policy override for aggregated models.
    pub failover: Option<FailoverPolicyConfig>,
}

/// Provider type marker for virtual providers that never forward requests
/// themselves: each of their models is an aggregated model mapping a public
/// model id to an ordered list of real upstream backends.
pub const AGGREGATE_PROVIDER_TYPE: &str = "aggregate";

/// One real backend of an aggregated model. `target` uses the same identifier
/// syntax as route targets: `providerId:modelId` or `providerId:*` (the
/// aggregate model's own id on that provider). Array order = priority.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct AggregateMemberConfig {
    pub target: String,
}

/// Failover policy for an aggregated model. All fields optional — defaults
/// live in `cc_gw_core::health::FailoverPolicy` (3 / 900s / 600s / common
/// auth+rate-limit+5xx codes; transport errors always count).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct FailoverPolicyConfig {
    pub consecutive_failures: Option<u32>,
    pub cooldown_seconds: Option<u64>,
    pub failure_window_seconds: Option<u64>,
    /// Upstream status codes counting as backend failures, e.g. "401"/"5xx".
    pub trigger_status_codes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RoutingPreset {
    pub name: String,
    pub model_routes: ModelRouteMap,
    /// Protocol-scoped routes snapshotted alongside the shared map. Additive:
    /// presets saved by older versions deserialize with empty maps.
    #[serde(skip_serializing_if = "ProtocolModelRoutes::is_empty")]
    pub model_routes_by_protocol: ProtocolModelRoutes,
    pub created_at: i64,
}

pub type ModelRouteMap = IndexMap<String, String>;

/// Protocol-family route maps for one endpoint. A unified custom endpoint can
/// receive the same source model over both Anthropic (`/v1/messages`) and
/// OpenAI (`/v1/chat/completions`, `/v1/responses`) clients; these maps let
/// each family forward to a different target instead of forcing one pinned
/// target (and therefore a protocol conversion). Rules here take precedence
/// over the shared `model_routes`; within a family the usual exact/wildcard
/// lookup applies. "openai" covers both OpenAI wire formats.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ProtocolModelRoutes {
    pub anthropic: ModelRouteMap,
    pub openai: ModelRouteMap,
    /// Gemini native ingress routes. Kept separate so a unified custom
    /// endpoint cannot accidentally send Gemini traffic to an Anthropic or
    /// OpenAI target.
    pub gemini: ModelRouteMap,
}

impl ProtocolModelRoutes {
    pub fn is_empty(&self) -> bool {
        self.anthropic.is_empty() && self.openai.is_empty() && self.gemini.is_empty()
    }

    /// Routes for the protocol family that serves `protocol`.
    pub fn for_protocol(&self, protocol: crate::provider::ProviderProtocol) -> &ModelRouteMap {
        match protocol {
            crate::provider::ProviderProtocol::AnthropicMessages => &self.anthropic,
            crate::provider::ProviderProtocol::OpenAiChatCompletions
            | crate::provider::ProviderProtocol::OpenAiResponses => &self.openai,
            crate::provider::ProviderProtocol::Gemini => &self.gemini,
        }
    }
}

/// One protocol surface of a provider. A provider may expose several (e.g. an
/// Anthropic-compatible surface and an OpenAI-compatible one) at different
/// base URLs sharing the same key set; requests prefer the surface whose
/// protocol matches the incoming endpoint protocol, avoiding cross-protocol
/// conversion. Empty array = only the primary surface (`base_url` + `type`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderEndpointConfig {
    pub id: String,
    pub label: Option<String>,
    /// "anthropic" | "openai" | "openai-responses" | "gemini" — the same
    /// marker space as `ProviderConfig::provider_type` protocol hints.
    pub protocol: String,
    pub base_url: String,
}

/// One named upstream API key. The effective key for a request is the first
/// entry marked `active: true`; when no entry is marked the first entry wins.
/// Empty array = the provider's legacy `api_key` field.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderKeyConfig {
    pub id: String,
    pub label: Option<String>,
    pub value: String,
    pub active: Option<bool>,
    /// Additive web-console hint: true when this named key has a value
    /// upstream. Only meaningful in redacted responses; never persisted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub configured: bool,
}

/// The named key that should authenticate requests: the first entry marked
/// `active`, else the first entry. `None` when no named keys are configured.
pub fn effective_provider_key(keys: &[ProviderKeyConfig]) -> Option<&ProviderKeyConfig> {
    keys.iter()
        .find(|key| key.active.unwrap_or(false))
        .or_else(|| keys.first())
}

fn protocol_marker(protocol: crate::provider::ProviderProtocol) -> &'static str {
    match protocol {
        crate::provider::ProviderProtocol::AnthropicMessages => "anthropic",
        crate::provider::ProviderProtocol::OpenAiChatCompletions => "openai",
        crate::provider::ProviderProtocol::OpenAiResponses => "openai-responses",
        crate::provider::ProviderProtocol::Gemini => "gemini",
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EndpointPathConfig {
    pub path: String,
    pub protocol: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomEndpointConfig {
    pub id: String,
    pub label: String,
    pub deletable: Option<bool>,
    pub paths: Vec<EndpointPathConfig>,
    pub path: Option<String>,
    pub protocol: Option<String>,
    pub enabled: Option<bool>,
    pub routing: Option<EndpointRoutingConfig>,
    pub routing_presets: Vec<RoutingPreset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderConfig {
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub auth_mode: Option<String>,
    pub default_model: Option<String>,
    pub non_stream_via_stream: Option<bool>,
    pub use_absolute_url: Option<bool>,
    /// When true, inject `stream_options.include_usage` on Anthropic→OpenAI
    /// streaming requests so the upstream returns a terminal usage chunk.
    /// Opt-in: some OpenAI-compatible upstreams reject/truncate the stream
    /// when they see it, yielding an empty response.
    pub stream_usage: Option<bool>,
    /// When true, Responses requests to this provider carry a stable,
    /// gateway-derived `prompt_cache_key` (scoped to the downstream API key,
    /// provider, model, protocol and upstream credential). Opt-in: only
    /// upstreams that accept the field should enable it.
    pub prompt_cache_key_enabled: Option<bool>,
    /// Per-minute upstream request cap for this provider; None or 0 = unlimited.
    /// When reached, further requests are held in queue (see `ratelimit`) until
    /// a window slot frees, instead of letting the upstream return 429.
    pub rpm_limit: Option<u32>,
    /// Max seconds a request may be held once the RPM cap is reached;
    /// None = 30s default. Beyond it the request is rejected with 429 + Retry-After.
    pub rpm_max_wait_seconds: Option<u64>,
    pub models: Vec<ProviderModelConfig>,
    pub extra_headers: HashMap<String, String>,
    #[serde(rename = "type")]
    pub provider_type: Option<String>,
    /// Additional protocol surfaces beyond the primary (`base_url` + `type`).
    pub endpoints: Vec<ProviderEndpointConfig>,
    /// Named upstream keys; the active one overrides `api_key` at request time.
    pub keys: Vec<ProviderKeyConfig>,
    /// Balance/quota adapter id ("deepseek" | "moonshot" | "siliconflow" |
    /// "openrouter"); None = no balance support for this provider.
    pub balance_adapter: Option<String>,
    /// Additive web-console hint: true when `api_key` holds a non-empty
    /// credential upstream. Only meaningful in redacted responses; never
    /// persisted (see `sanitize_for_web`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub api_key_configured: bool,
    /// Request-only instruction from the console: delete the stored API key.
    /// Deserialized from PUT bodies, never written to disk or returned by GET.
    #[serde(default, skip_serializing)]
    pub clear_api_key: bool,
}

impl ProviderConfig {
    /// Aggregate providers are virtual: they carry aggregated models that
    /// expand to real backends during routing and never forward requests.
    pub fn is_aggregate(&self) -> bool {
        self.provider_type.as_deref() == Some(AGGREGATE_PROVIDER_TYPE)
    }

    /// Replace every credential with a redaction sentinel and expose additive
    /// `*Configured` booleans. Called by `GatewayConfig::sanitize_for_web`
    /// before any config is serialized to the admin browser.
    fn redact_secrets_for_web(&mut self) {
        self.clear_api_key = false;
        self.api_key_configured = self
            .api_key
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty());
        self.api_key = if self.api_key_configured {
            Some(REDACTED_SECRET.to_string())
        } else {
            None
        };

        for key in &mut self.keys {
            key.configured = !key.value.trim().is_empty();
            if key.configured {
                key.value = REDACTED_SECRET.to_string();
            } else {
                key.value.clear();
            }
        }

        for (name, value) in &mut self.extra_headers {
            if is_sensitive_header_name(name) && !value.trim().is_empty() {
                *value = REDACTED_SECRET.to_string();
            }
        }
    }

    /// Merge credentials from an already-stored provider into this incoming
    /// one (server-side write-only contract):
    /// - omitted / blank / redacted `api_key` keeps the stored value;
    /// - `clear_api_key = true` deletes the stored legacy key;
    /// - a genuine non-empty value replaces the stored value;
    /// - named keys are matched by id; a blank/redacted `value` keeps the
    ///   stored value, and keys absent from the list stay deleted;
    /// - sensitive extra headers (auth/token/secret) with a blank or redacted
    ///   value keep the stored value; deleting the header row removes it.
    ///
    /// Never resurrects a secret for a provider or named key that is absent
    /// from the incoming list, and never persists a sentinel.
    pub fn merge_secrets_from(&mut self, current: &ProviderConfig) {
        if self.clear_api_key {
            self.api_key = None;
        } else if self.api_key.as_deref().map_or(true, |value| {
            value.trim().is_empty() || is_redacted_secret(value)
        }) {
            self.api_key = current.api_key.clone();
        }
        self.clear_api_key = false;
        self.api_key_configured = false;

        for key in &mut self.keys {
            if is_redacted_secret(&key.value) || key.value.trim().is_empty() {
                match current.keys.iter().find(|item| item.id == key.id) {
                    Some(current_key) => key.value = current_key.value.clone(),
                    // No stored counterpart (renamed/new id): a sentinel must
                    // never reach disk. Clearing it lets validation reject the
                    // key instead of persisting the placeholder.
                    None if is_redacted_secret(&key.value) => key.value.clear(),
                    None => {}
                }
            }
            key.configured = false;
        }

        let mut drop_headers: Vec<String> = Vec::new();
        for (name, value) in self.extra_headers.iter_mut() {
            let is_sentinel = is_redacted_secret(value);
            let preserve =
                is_sentinel || (is_sensitive_header_name(name) && value.trim().is_empty());
            if !preserve {
                continue;
            }
            match current
                .extra_headers
                .iter()
                .find(|(current_name, _)| current_name.eq_ignore_ascii_case(name))
            {
                Some((_, current_value)) => *value = current_value.clone(),
                // A sentinel with no stored counterpart (renamed/cleared
                // header) must never reach disk. A blank new header may stay.
                None if is_sentinel => drop_headers.push(name.clone()),
                None => {}
            }
        }
        for name in drop_headers {
            self.extra_headers.remove(&name);
        }
    }

    /// Drop request-only placeholders for a provider that is not present in
    /// the stored config (fresh provider): there is no secret to preserve, so
    /// a sentinel must not be saved or forwarded.
    fn clear_request_only_flags(&mut self) {
        self.clear_api_key = false;
        self.api_key_configured = false;
        if self.api_key.as_deref().is_some_and(is_redacted_secret) {
            self.api_key = None;
        }
        for key in &mut self.keys {
            key.configured = false;
            if is_redacted_secret(&key.value) {
                key.value.clear();
            }
        }
        self.extra_headers
            .retain(|_, value| !is_redacted_secret(value));
    }

    /// Resolve an incoming provider's credentials against the stored provider
    /// (`None` = brand-new provider). Used by the full-config write path and
    /// by admin draft endpoints (connection test / model probe) that accept an
    /// unsaved, possibly redacted provider.
    pub fn resolve_incoming_secrets(&mut self, current: Option<&ProviderConfig>) {
        match current {
            Some(current) => self.merge_secrets_from(current),
            None => self.clear_request_only_flags(),
        }
    }

    /// Whether gateway-derived prompt cache keys may be sent to this provider.
    pub fn prompt_cache_key_enabled(&self) -> bool {
        self.prompt_cache_key_enabled.unwrap_or(false)
    }

    /// Request-scoped view of this provider for `request_protocol`:
    /// - Endpoint selection: a surface whose protocol matches the request
    ///   overrides `base_url`/`provider_type` (native path, no conversion);
    ///   otherwise the primary surface stays and the proxy converts.
    /// - Key selection: the effective named key overrides `api_key`.
    /// Downstream consumers (forward_request, build_headers, converters) keep
    /// reading the same `base_url`/`api_key`/`provider_type` fields untouched.
    pub fn effective_for_protocol(
        &self,
        request_protocol: crate::provider::ProviderProtocol,
    ) -> ProviderConfig {
        let matched = self
            .endpoints
            .iter()
            .find(|endpoint| endpoint.protocol == protocol_marker(request_protocol));
        let mut view = match matched {
            Some(endpoint) => self.endpoint_view(endpoint),
            None => self.clone(),
        };
        if let Some(key) = effective_provider_key(&self.keys) {
            view.api_key = Some(key.value.clone());
        }
        view
    }

    /// View of this provider routed through `endpoint`: its `base_url` and
    /// protocol marker override the primary surface, and a stale
    /// anthropic-version header is dropped so the endpoint's protocol stays
    /// authoritative. Used by `effective_for_protocol` and by endpoint-level
    /// model probing.
    pub fn endpoint_view(&self, endpoint: &ProviderEndpointConfig) -> ProviderConfig {
        let mut view = self.clone();
        view.base_url = endpoint.base_url.clone();
        view.provider_type = Some(endpoint.protocol.clone());
        // Endpoint base URLs are surface bases (the proxy appends the protocol
        // path), never complete chat URLs — don't inherit the primary's
        // absolute-URL mode (Huawei-style), or requests would POST the bare
        // endpoint root.
        view.use_absolute_url = None;
        if endpoint.protocol != "anthropic" {
            view.extra_headers
                .retain(|key, _| !key.eq_ignore_ascii_case("anthropic-version"));
        }
        view
    }

    /// True when this provider can serve `protocol` natively — no
    /// cross-protocol conversion: one of its extra endpoints speaks the
    /// protocol, or the primary surface's wire format already matches.
    /// Routing uses this to prefer protocol-compatible providers when
    /// several offer the same model.
    pub fn serves_protocol_natively(
        &self,
        request_protocol: crate::provider::ProviderProtocol,
    ) -> bool {
        let marker = protocol_marker(request_protocol);
        if self
            .endpoints
            .iter()
            .any(|endpoint| endpoint.protocol == marker)
        {
            return true;
        }
        // Primary surface: None unwraps to "openai" downstream
        // (`provider_type_name`), so an untyped provider speaks openai-chat.
        match self.provider_type.as_deref().unwrap_or("openai") {
            "anthropic" => marker == "anthropic",
            // openai-chat-compatible dialects (deepseek/kimi/custom/huawei)
            // share the openai wire format natively.
            "openai" | "deepseek" | "kimi" | "custom" | "huawei" => marker == "openai",
            "openai-responses" => marker == "openai-responses",
            "gemini" => marker == "gemini",
            // `aggregate` (and unknown future types) has no upstream surface
            // of its own — only reachable via the compatibility fallback pass.
            _ => false,
        }
    }
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            base_url: String::new(),
            api_key: None,
            auth_mode: None,
            default_model: None,
            non_stream_via_stream: None,
            use_absolute_url: None,
            stream_usage: None,
            prompt_cache_key_enabled: None,
            rpm_limit: None,
            rpm_max_wait_seconds: None,
            models: Vec::new(),
            extra_headers: HashMap::new(),
            provider_type: None,
            endpoints: Vec::new(),
            keys: Vec::new(),
            balance_adapter: None,
            api_key_configured: false,
            clear_api_key: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DefaultsConfig {
    pub completion: Option<String>,
    pub reasoning: Option<String>,
    pub background: Option<String>,
    pub long_context_threshold: u64,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            completion: None,
            reasoning: None,
            background: None,
            long_context_threshold: 60_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EndpointCompatibilityConfig {
    pub enabled: bool,
}

impl Default for EndpointCompatibilityConfig {
    fn default() -> Self {
        Self { enabled: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EndpointRoutingConfig {
    pub defaults: DefaultsConfig,
    pub model_routes: ModelRouteMap,
    /// Per-protocol-family routes; take precedence over `model_routes` so a
    /// unified endpoint can branch the same source model by protocol.
    #[serde(skip_serializing_if = "ProtocolModelRoutes::is_empty")]
    pub model_routes_by_protocol: ProtocolModelRoutes,
    pub compatibility: Option<EndpointCompatibilityConfig>,
}

impl Default for EndpointRoutingConfig {
    fn default() -> Self {
        Self {
            defaults: DefaultsConfig::default(),
            model_routes: Default::default(),
            model_routes_by_protocol: Default::default(),
            compatibility: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HttpConfig {
    pub enabled: bool,
    pub port: u16,
    pub host: Option<String>,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            port: DEFAULT_PORT,
            host: Some(DEFAULT_HOST.to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HttpsConfig {
    pub enabled: bool,
    pub port: u16,
    pub host: Option<String>,
    pub key_path: String,
    pub cert_path: String,
    pub ca_path: Option<String>,
}

impl Default for HttpsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_HTTPS_PORT,
            host: Some(DEFAULT_HOST.to_string()),
            key_path: String::new(),
            cert_path: String::new(),
            ca_path: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebAuthConfig {
    pub enabled: bool,
    pub username: Option<String>,
    pub password_hash: Option<String>,
    pub password_salt: Option<String>,
}

impl Default for WebAuthConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            username: None,
            password_hash: None,
            password_salt: None,
        }
    }
}

/// 计费配置 — 查询期定价（`billing.rs` 引擎的消费方），热加载生效。
/// 价格与汇率均为估算口径：改价/改汇率后历史成本随之重算。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct BillingConfig {
    /// 展示货币："CNY"（默认）| "USD"。价格条目保留原币，展示时按 rates 换算。
    pub display_currency: Option<String>,
    /// 源币大写码 → 1 单位源币折多少展示货币；内置默认 1 USD = 7.20 CNY，
    /// 可按需覆盖（如 1 USD = 0.125 CNY 不合理时用户自填）。
    pub rates: HashMap<String, f64>,
    /// 模型价覆盖：键为 `model-id`（全局）或 `providerId:modelId`（限定
    /// provider）。只做键的精确匹配，优先级 高于内置价格表。
    pub model_prices: HashMap<String, ModelPriceOverride>,
}

/// 单模型价覆盖（每 1M tokens，原币计；0.0 合法）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelPriceOverride {
    /// "USD" | "CNY"（大小写不敏感）。
    pub currency: String,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_creation: f64,
    /// 30 分钟 TTL 缓存写价；缺省时沿用 `cache_creation`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_30m: Option<f64>,
    /// 12 小时 TTL 缓存写价；缺省时沿用 `cache_creation`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_12h: Option<f64>,
    /// 展示用备注（如"企业协议价"），可空。
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GatewayConfig {
    pub http: Option<HttpConfig>,
    pub https: Option<HttpsConfig>,
    pub port: Option<u16>,
    pub host: Option<String>,
    pub providers: Vec<ProviderConfig>,
    pub defaults: DefaultsConfig,
    pub enable_routing_fallback: Option<bool>,
    pub log_retention_days: Option<u32>,
    pub log_export_timeout_seconds: Option<u32>,
    /// 流式转发逐 chunk 空闲超时（秒）：上游在流中途长时间不发送任何
    /// 字节时主动终止，避免挂起的流永久占用请求槽位。默认 300。
    pub upstream_stream_idle_timeout_seconds: Option<u64>,
    pub model_routes: ModelRouteMap,
    pub endpoint_routing: HashMap<String, EndpointRoutingConfig>,
    pub custom_endpoints: Vec<CustomEndpointConfig>,
    pub routing_presets: HashMap<String, Vec<RoutingPreset>>,
    /// Payload capture is an explicit opt-in diagnostic switch for new
    /// installs (see `Default`). Field-level `default` keeps configs written
    /// before these fields existed as `None`, so the runtime can retain the
    /// historical capture-on behavior instead of inheriting the new
    /// `Default` value for missing fields.
    #[serde(default)]
    pub store_request_payloads: Option<bool>,
    #[serde(default)]
    pub store_response_payloads: Option<bool>,
    #[serde(default)]
    pub store_payloads: Option<bool>,
    pub log_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_logging: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_logging: Option<bool>,
    pub body_limit: Option<u64>,
    pub web_auth: Option<WebAuthConfig>,
    pub billing: BillingConfig,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        let defaults = DefaultsConfig::default();
        let mut endpoint_routing = HashMap::new();
        endpoint_routing.insert(
            "anthropic".to_string(),
            EndpointRoutingConfig {
                defaults: defaults.clone(),
                model_routes: Default::default(),
                model_routes_by_protocol: Default::default(),
                compatibility: None,
            },
        );
        endpoint_routing.insert(
            "openai".to_string(),
            EndpointRoutingConfig {
                defaults: defaults.clone(),
                model_routes: Default::default(),
                model_routes_by_protocol: Default::default(),
                compatibility: None,
            },
        );
        endpoint_routing.insert(
            "gemini".to_string(),
            EndpointRoutingConfig {
                defaults: defaults.clone(),
                model_routes: Default::default(),
                model_routes_by_protocol: Default::default(),
                compatibility: None,
            },
        );

        Self {
            http: Some(HttpConfig::default()),
            https: Some(HttpsConfig::default()),
            port: Some(DEFAULT_PORT),
            host: Some(DEFAULT_HOST.to_string()),
            providers: Vec::new(),
            defaults,
            enable_routing_fallback: Some(false),
            log_retention_days: Some(30),
            log_export_timeout_seconds: None,
            upstream_stream_idle_timeout_seconds: None,
            model_routes: Default::default(),
            endpoint_routing,
            custom_endpoints: Vec::new(),
            routing_presets: HashMap::new(),
            // New installations record request/response metadata only.
            // Full payload capture is an explicit diagnostic opt-in.
            store_request_payloads: Some(false),
            store_response_payloads: Some(false),
            store_payloads: None,
            log_level: Some("info".to_string()),
            request_logging: None,
            response_logging: None,
            body_limit: Some(DEFAULT_BODY_LIMIT),
            web_auth: Some(WebAuthConfig::default()),
            billing: BillingConfig::default(),
        }
    }
}

impl GatewayConfig {
    /// Redacted, browser-safe view of this config: web-auth password material
    /// and every provider credential are replaced with the redaction sentinel,
    /// plus additive `*Configured` booleans. Read paths (`GET /api/config`,
    /// config info, preset apply responses) must use this; write paths merge
    /// the sentinel back via [`GatewayConfig::merge_redacted_secrets`].
    pub fn sanitize_for_web(&self) -> Self {
        let mut cloned = self.clone();
        if let Some(web_auth) = cloned.web_auth.as_mut() {
            web_auth.password_hash = None;
            web_auth.password_salt = None;
        }
        for provider in &mut cloned.providers {
            provider.redact_secrets_for_web();
        }
        cloned
    }

    /// Normalize an incoming (possibly redacted) write against the stored
    /// config. Call once on every full-config write path — provider CRUD,
    /// preset apply, settings saves, auth updates — before validation/save.
    ///
    /// Providers are matched by id. Credentials omitted, blank, or equal to
    /// [`REDACTED_SECRET`] inherit the stored value; genuine values replace
    /// them. Providers and named keys absent from `incoming` stay deleted (no
    /// resurrection), and a brand-new provider never persists a sentinel.
    pub fn merge_redacted_secrets(&mut self, current: &GatewayConfig) {
        for provider in &mut self.providers {
            provider.resolve_incoming_secrets(
                current
                    .providers
                    .iter()
                    .find(|existing| existing.id == provider.id),
            );
        }
    }

    pub fn validate(&self) -> Result<()> {
        let http_enabled = self.http.as_ref().map(|cfg| cfg.enabled).unwrap_or(false);
        let https_enabled = self.https.as_ref().map(|cfg| cfg.enabled).unwrap_or(false);
        if !http_enabled && !https_enabled {
            bail!("至少需要启用 HTTP 或 HTTPS 协议");
        }

        self.validate_provider_ids()?;
        self.validate_provider_rate_limits()?;
        Ok(())
    }

    fn validate_provider_rate_limits(&self) -> Result<()> {
        const MAX_RPM_LIMIT: u32 = 1_000_000;
        const MAX_RPM_WAIT_SECONDS: u64 = 86_400;
        for provider in &self.providers {
            if let Some(rpm_limit) = provider.rpm_limit {
                if rpm_limit > MAX_RPM_LIMIT {
                    bail!(
                        "Provider {} 的 RPM 限额不能超过 {MAX_RPM_LIMIT}: {rpm_limit}",
                        provider.id
                    );
                }
            }
            if let Some(wait_seconds) = provider.rpm_max_wait_seconds {
                if wait_seconds > MAX_RPM_WAIT_SECONDS {
                    bail!(
                        "Provider {} 的 RPM 最长等待秒数不能超过 {MAX_RPM_WAIT_SECONDS}: {wait_seconds}",
                        provider.id
                    );
                }
            }
        }
        Ok(())
    }

    pub fn validate_for_save(&self) -> Result<()> {
        self.validate()?;
        self.validate_route_provider_references()?;
        self.validate_aggregate_providers()?;
        self.validate_provider_surfaces()?;
        self.validate_billing()?;
        if let Some(seconds) = self.upstream_stream_idle_timeout_seconds {
            if !(1..=86_400).contains(&seconds) {
                bail!("上游流式空闲超时秒数必须在 1-86400 之间: {seconds}");
            }
        }
        Ok(())
    }

    /// Validates the additive Provider 2.0 surfaces: multi-protocol endpoints
    /// (unique non-empty ids, known protocol, http(s) baseUrl) and named keys
    /// (unique non-empty ids). Exactly-one-active is NOT enforced here — the
    /// read path normalizes (first marked active, else first entry).
    fn validate_provider_surfaces(&self) -> Result<()> {
        const KNOWN_PROTOCOLS: [&str; 4] = ["anthropic", "openai", "openai-responses", "gemini"];
        const KNOWN_BALANCE_ADAPTERS: [&str; 4] =
            ["deepseek", "moonshot", "siliconflow", "openrouter"];
        for provider in &self.providers {
            // Aggregate providers are virtual: surfaces/keys/balance would be
            // silently ignored at request time, so reject them at save.
            if provider.is_aggregate()
                && (!provider.endpoints.is_empty()
                    || !provider.keys.is_empty()
                    || provider.balance_adapter.is_some())
            {
                bail!(
                    "聚合 Provider {} 不能配置多协议端点、命名密钥或余额适配器",
                    provider.id
                );
            }
            let mut endpoint_ids = HashSet::new();
            for endpoint in &provider.endpoints {
                if endpoint.id.trim().is_empty() {
                    bail!("Provider {} 存在 id 为空的多协议端点", provider.id);
                }
                if !endpoint_ids.insert(endpoint.id.clone()) {
                    bail!(
                        "Provider {} 的多协议端点 id 重复: {}",
                        provider.id,
                        endpoint.id
                    );
                }
                if !KNOWN_PROTOCOLS.contains(&endpoint.protocol.as_str()) {
                    bail!(
                        "Provider {} 端点 {} 的协议无效: {}（可选 anthropic / openai / openai-responses / gemini）",
                        provider.id,
                        endpoint.id,
                        endpoint.protocol
                    );
                }
                let base = endpoint.base_url.trim();
                if base.is_empty() || !(base.starts_with("http://") || base.starts_with("https://"))
                {
                    bail!(
                        "Provider {} 端点 {} 的 baseUrl 必须是 http(s) 地址",
                        provider.id,
                        endpoint.id
                    );
                }
            }
            let mut key_ids = HashSet::new();
            for key in &provider.keys {
                if key.id.trim().is_empty() {
                    bail!("Provider {} 存在 id 为空的命名密钥", provider.id);
                }
                if !key_ids.insert(key.id.clone()) {
                    bail!("Provider {} 的命名密钥 id 重复: {}", provider.id, key.id);
                }
                if key.value.trim().is_empty() {
                    bail!(
                        "Provider {} 的命名密钥 {} 未填写密钥值",
                        provider.id,
                        key.id
                    );
                }
            }
            if let Some(adapter) = provider.balance_adapter.as_deref() {
                if !KNOWN_BALANCE_ADAPTERS.contains(&adapter) {
                    bail!(
                        "Provider {} 的余额适配器无效: {}（可选 deepseek / moonshot / siliconflow / openrouter）",
                        provider.id,
                        adapter
                    );
                }
            }
        }
        Ok(())
    }

    /// 校验计费配置：展示货币枚举、汇率键值域、覆盖键/币种/四价范围。
    /// 手改 config.json 的非法值在保存时被拦下；引擎侧对无法解析的条目
    /// 也会跳过（宁可未计价不可错算）。
    fn validate_billing(&self) -> Result<()> {
        const MAX_PRICE: f64 = 1_000_000.0;
        const MAX_RATE: f64 = 10_000.0;
        if let Some(currency) = self.billing.display_currency.as_deref() {
            if crate::billing::Currency::parse(currency).is_none() {
                bail!("展示货币无效: {currency}（可选 CNY / USD）");
            }
        }
        for (code, rate) in &self.billing.rates {
            if code.trim().is_empty() {
                bail!("计费汇率表存在空源币代码");
            }
            if !rate.is_finite() || *rate <= 0.0 || *rate > MAX_RATE {
                bail!("计费汇率 {code} 必须在 (0, {MAX_RATE}] 区间内: {rate}");
            }
        }
        for (key, price) in &self.billing.model_prices {
            if key.trim().is_empty() {
                bail!("模型价格覆盖存在空键（model-id 或 providerId:modelId）");
            }
            if crate::billing::Currency::parse(&price.currency).is_none() {
                bail!(
                    "价格覆盖 {key} 的币种无效: {}（可选 USD / CNY）",
                    price.currency
                );
            }
            for (field, value) in [
                ("输入价", price.input),
                ("输出价", price.output),
                ("缓存读价", price.cache_read),
                ("缓存写价", price.cache_creation),
            ] {
                if !value.is_finite() || value < 0.0 || value > MAX_PRICE {
                    bail!("价格覆盖 {key} 的{field}必须在 [0, {MAX_PRICE}] 区间内: {value}");
                }
            }
            for (field, value) in [
                ("缓存写 30 分钟价", price.cache_write_30m),
                ("缓存写 12 小时价", price.cache_write_12h),
            ] {
                if let Some(value) = value {
                    if !value.is_finite() || value < 0.0 || value > MAX_PRICE {
                        bail!("价格覆盖 {key} 的{field}必须在 [0, {MAX_PRICE}] 区间内: {value}");
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_provider_ids(&self) -> Result<HashSet<String>> {
        let mut provider_ids = HashSet::new();
        for provider in &self.providers {
            let provider_id = provider.id.trim();
            if provider_id.is_empty() {
                bail!("Provider ID 不能为空");
            }
            if !provider_ids.insert(provider_id.to_string()) {
                bail!("Provider ID 重复: {provider_id}");
            }
        }
        Ok(provider_ids)
    }

    fn validate_route_provider_references(&self) -> Result<()> {
        let provider_ids = self.validate_provider_ids()?;
        let validate_route_target = |scope: &str, target: &str| -> Result<()> {
            let Some((provider_id, _)) = target.split_once(':') else {
                return Ok(());
            };
            let provider_id = provider_id.trim();
            if provider_id.is_empty() {
                bail!("{scope} 的路由目标 provider 不能为空: {target}");
            }
            if !provider_ids.contains(provider_id) {
                bail!("{scope} 的路由目标引用了不存在的 Provider: {provider_id}");
            }
            Ok(())
        };
        let validate_defaults = |scope: &str, defaults: &DefaultsConfig| -> Result<()> {
            if let Some(target) = defaults.completion.as_deref() {
                validate_route_target(&format!("{scope}.completion"), target)?;
            }
            if let Some(target) = defaults.reasoning.as_deref() {
                validate_route_target(&format!("{scope}.reasoning"), target)?;
            }
            if let Some(target) = defaults.background.as_deref() {
                validate_route_target(&format!("{scope}.background"), target)?;
            }
            Ok(())
        };
        let validate_routes = |scope: &str, routes: &ModelRouteMap| -> Result<()> {
            for (source, target) in routes {
                validate_route_target(&format!("{scope}.{source}"), target)?;
            }
            Ok(())
        };
        // Gemini is passthrough-only: every explicitly pinned target must be a
        // provider that speaks the Gemini wire protocol natively. Bare model
        // ids are left to runtime resolution (which applies the same rule);
        // wildcard `provider:*` targets are checked because the provider is
        // still explicit.
        let validate_gemini_target = |scope: &str, target: &str| -> Result<()> {
            let Some((provider_id, _)) = target.split_once(':') else {
                return Ok(());
            };
            let Some(provider) = self
                .providers
                .iter()
                .find(|provider| provider.id == provider_id.trim())
            else {
                return Ok(()); // existence handled above
            };
            if !provider.serves_protocol_natively(crate::provider::ProviderProtocol::Gemini) {
                bail!(
                    "{scope} 的 Gemini 路由目标必须使用 Gemini 原生协议上游，不能指向 Provider {provider_id}"
                );
            }
            Ok(())
        };
        let validate_gemini_defaults = |scope: &str, defaults: &DefaultsConfig| -> Result<()> {
            for (slot, target) in [
                ("completion", defaults.completion.as_deref()),
                ("reasoning", defaults.reasoning.as_deref()),
                ("background", defaults.background.as_deref()),
            ] {
                if let Some(target) = target {
                    validate_gemini_target(&format!("{scope}.{slot}"), target)?;
                }
            }
            Ok(())
        };
        let validate_gemini_routes = |scope: &str, routes: &ModelRouteMap| -> Result<()> {
            for (source, target) in routes {
                validate_gemini_target(&format!("{scope}.{source}"), target)?;
            }
            Ok(())
        };
        validate_defaults("defaults", &self.defaults)?;
        validate_routes("modelRoutes", &self.model_routes)?;
        for (endpoint, routing) in &self.endpoint_routing {
            validate_defaults(
                &format!("endpointRouting.{endpoint}.defaults"),
                &routing.defaults,
            )?;
            validate_routes(
                &format!("endpointRouting.{endpoint}.modelRoutes"),
                &routing.model_routes,
            )?;
            validate_routes(
                &format!("endpointRouting.{endpoint}.modelRoutesByProtocol.anthropic"),
                &routing.model_routes_by_protocol.anthropic,
            )?;
            validate_routes(
                &format!("endpointRouting.{endpoint}.modelRoutesByProtocol.openai"),
                &routing.model_routes_by_protocol.openai,
            )?;
            validate_routes(
                &format!("endpointRouting.{endpoint}.modelRoutesByProtocol.gemini"),
                &routing.model_routes_by_protocol.gemini,
            )?;
            let is_gemini_surface = endpoint == "gemini"
                || self.custom_endpoints.iter().any(|custom| {
                    &custom.id == endpoint
                        && (custom.protocol.as_deref() == Some("gemini")
                            || custom.paths.iter().any(|path| path.protocol == "gemini"))
                });
            if is_gemini_surface {
                validate_gemini_defaults(
                    &format!("endpointRouting.{endpoint}.defaults"),
                    &routing.defaults,
                )?;
                validate_gemini_routes(
                    &format!("endpointRouting.{endpoint}.modelRoutes"),
                    &routing.model_routes,
                )?;
                validate_gemini_routes(
                    &format!("endpointRouting.{endpoint}.modelRoutesByProtocol.gemini"),
                    &routing.model_routes_by_protocol.gemini,
                )?;
            }
        }
        for endpoint in &self.custom_endpoints {
            // Built-in endpoint names already address fixed ingress routes and
            // their own routing slot; a custom endpoint with the same id would
            // be unreachable and could shadow that slot.
            if matches!(endpoint.id.as_str(), "anthropic" | "openai" | "gemini") {
                bail!(
                    "自定义端点 id 不能使用内置端点名: {}（anthropic / openai / gemini）",
                    endpoint.id
                );
            }
            if let Some(routing) = endpoint.routing.as_ref() {
                validate_defaults(
                    &format!("customEndpoints.{}.routing.defaults", endpoint.id),
                    &routing.defaults,
                )?;
                validate_routes(
                    &format!("customEndpoints.{}.routing.modelRoutes", endpoint.id),
                    &routing.model_routes,
                )?;
                validate_routes(
                    &format!(
                        "customEndpoints.{}.routing.modelRoutesByProtocol.anthropic",
                        endpoint.id
                    ),
                    &routing.model_routes_by_protocol.anthropic,
                )?;
                validate_routes(
                    &format!(
                        "customEndpoints.{}.routing.modelRoutesByProtocol.openai",
                        endpoint.id
                    ),
                    &routing.model_routes_by_protocol.openai,
                )?;
                validate_routes(
                    &format!(
                        "customEndpoints.{}.routing.modelRoutesByProtocol.gemini",
                        endpoint.id
                    ),
                    &routing.model_routes_by_protocol.gemini,
                )?;
                let is_gemini_surface = endpoint.protocol.as_deref() == Some("gemini")
                    || endpoint.paths.iter().any(|path| path.protocol == "gemini");
                if is_gemini_surface {
                    validate_gemini_defaults(
                        &format!("customEndpoints.{}.routing.defaults", endpoint.id),
                        &routing.defaults,
                    )?;
                    validate_gemini_routes(
                        &format!("customEndpoints.{}.routing.modelRoutes", endpoint.id),
                        &routing.model_routes,
                    )?;
                    validate_gemini_routes(
                        &format!(
                            "customEndpoints.{}.routing.modelRoutesByProtocol.gemini",
                            endpoint.id
                        ),
                        &routing.model_routes_by_protocol.gemini,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Validate aggregated models: members only on aggregate providers, every
    /// member resolvable and non-nested, failover numbers in range. Only run
    /// on save — startup keeps tolerating dangling references (consistent
    /// with route targets), `expand_route_plan` skips dead members at runtime.
    fn validate_aggregate_providers(&self) -> Result<()> {
        let providers_by_id: HashMap<&str, &ProviderConfig> = self
            .providers
            .iter()
            .map(|provider| (provider.id.as_str(), provider))
            .collect();

        for provider in &self.providers {
            for model in &provider.models {
                let scope = format!("Provider {} 的模型 {}", provider.id, model.id);
                let members = model.members.as_deref().unwrap_or(&[]);

                if !provider.is_aggregate() {
                    if !members.is_empty() {
                        bail!(
                            "{scope} 配置了 members，但 members 仅支持聚合类型（type=aggregate）的 Provider"
                        );
                    }
                    if model.failover.is_some() {
                        bail!(
                            "{scope} 配置了 failover，但 failover 仅支持聚合类型（type=aggregate）的 Provider"
                        );
                    }
                    continue;
                }

                if members.is_empty() {
                    bail!("聚合 {scope} 未配置后端成员（members）");
                }

                for member in members {
                    let Some((member_provider_id, member_model_id)) = member.target.split_once(':')
                    else {
                        bail!(
                            "{scope} 的成员 target 必须形如 providerId:modelId: {}",
                            member.target
                        );
                    };
                    if member_provider_id.trim().is_empty() || member_model_id.trim().is_empty() {
                        bail!(
                            "{scope} 的成员 target 必须形如 providerId:modelId: {}",
                            member.target
                        );
                    }
                    let Some(member_provider) = providers_by_id.get(member_provider_id.trim())
                    else {
                        bail!(
                            "{scope} 的成员 target 引用了不存在的 Provider: {}",
                            member_provider_id.trim()
                        );
                    };
                    if member_provider.is_aggregate() {
                        bail!(
                            "{scope} 的成员 target 不能指向另一个聚合 Provider: {}（不支持嵌套聚合）",
                            member_provider_id.trim()
                        );
                    }
                }

                if let Some(failover) = model.failover.as_ref() {
                    if let Some(value) = failover.consecutive_failures {
                        if value < 1 {
                            bail!("{scope} 的连续失败阈值必须 ≥ 1: {value}");
                        }
                    }
                    if let Some(seconds) = failover.cooldown_seconds {
                        if !(1..=86_400).contains(&seconds) {
                            bail!("{scope} 的冷却秒数必须在 1-86400 之间: {seconds}");
                        }
                    }
                    if let Some(seconds) = failover.failure_window_seconds {
                        if seconds < 1 {
                            bail!("{scope} 的失败判定窗口秒数必须 ≥ 1: {seconds}");
                        }
                    }
                    if let Some(codes) = failover.trigger_status_codes.as_deref() {
                        for code in codes {
                            if !is_valid_status_code_token(code) {
                                bail!("{scope} 的触发状态码必须形如 \"429\" 或 \"5xx\": {code}");
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn effective_http(&self) -> Option<HttpConfig> {
        self.http.clone().filter(|cfg| cfg.enabled)
    }

    pub fn effective_https(&self) -> Option<HttpsConfig> {
        self.https
            .clone()
            .filter(|cfg| cfg.enabled && !cfg.key_path.is_empty() && !cfg.cert_path.is_empty())
    }
}

/// "Nxx" class token ("5xx") or a three-digit status code ("429") within
/// 100-599.
fn is_valid_status_code_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() != 3 {
        return false;
    }
    let class = bytes[0].wrapping_sub(b'0');
    if bytes[1] == b'x' && bytes[2] == b'x' {
        return (1..=5).contains(&class);
    }
    (1..=5).contains(&class) && bytes[1].is_ascii_digit() && bytes[2].is_ascii_digit()
}

fn env_path<F>(get_var: &mut F, key: &str) -> Option<PathBuf>
where
    F: FnMut(&str) -> Option<OsString>,
{
    get_var(key)
        .filter(|value| !value.as_os_str().is_empty())
        .map(PathBuf::from)
}

fn resolve_paths_with_env<F>(mut get_var: F) -> Result<GatewayPaths>
where
    F: FnMut(&str) -> Option<OsString>,
{
    let home_dir = if let Some(override_path) = env_path(&mut get_var, "CC_GW_HOME") {
        override_path
    } else if let Some(home) = env_path(&mut get_var, "HOME") {
        home.join(".cc-gw")
    } else if let Some(user_profile) = env_path(&mut get_var, "USERPROFILE") {
        user_profile.join(".cc-gw")
    } else if let (Some(home_drive), Some(home_path)) = (
        env_path(&mut get_var, "HOMEDRIVE"),
        env_path(&mut get_var, "HOMEPATH"),
    ) {
        home_drive.join(home_path).join(".cc-gw")
    } else {
        bail!("无法确定 HOME 目录，请设置 HOME、USERPROFILE 或 CC_GW_HOME");
    };

    let config_path = home_dir.join("config.json");
    let data_dir = home_dir.join("data");
    let db_path = data_dir.join("gateway.db");
    let log_dir = home_dir.join("logs");

    Ok(GatewayPaths {
        home_dir,
        config_path,
        data_dir,
        db_path,
        log_dir,
    })
}

pub fn resolve_paths() -> Result<GatewayPaths> {
    resolve_paths_with_env(|key| env::var_os(key))
}

impl GatewayConfig {
    /// Additive migration: configs written before the Gemini endpoint existed
    /// have no `endpointRouting.gemini` entry. The endpoint is always
    /// available, so materialize one instead of failing every Gemini request on
    /// a fresh (or upgraded) install.
    pub fn ensure_builtin_endpoint_routing(&mut self) {
        let defaults = self.defaults.clone();
        // Gemini is passthrough-only: an inherited explicit target that needs
        // cross-protocol conversion could never resolve, and `validate_for_save`
        // would reject the whole config. Bare ids and native targets carry over.
        let defaults = DefaultsConfig {
            completion: self.gemini_compatible_target(defaults.completion),
            reasoning: self.gemini_compatible_target(defaults.reasoning),
            background: self.gemini_compatible_target(defaults.background),
            long_context_threshold: defaults.long_context_threshold,
        };
        self.endpoint_routing
            .entry("gemini".to_string())
            .or_insert_with(|| EndpointRoutingConfig {
                defaults,
                model_routes: Default::default(),
                model_routes_by_protocol: Default::default(),
                compatibility: None,
            });
    }

    /// Keeps a default target only when the Gemini surface could use it: bare
    /// model ids defer to runtime resolution, explicit targets must reference a
    /// native Gemini provider (unknown providers are left to validation).
    fn gemini_compatible_target(&self, target: Option<String>) -> Option<String> {
        target.filter(|target| match target.split_once(':') {
            Some((provider_id, _)) => self
                .providers
                .iter()
                .find(|provider| provider.id == provider_id.trim())
                .map(|provider| {
                    provider.serves_protocol_natively(crate::provider::ProviderProtocol::Gemini)
                })
                .unwrap_or(true),
            None => true,
        })
    }
}

fn apply_protocol_migration(config: &mut GatewayConfig) {
    if config.http.is_none() && config.https.is_none() {
        config.http = Some(HttpConfig {
            enabled: true,
            port: config.port.unwrap_or(DEFAULT_PORT),
            host: Some(
                config
                    .host
                    .clone()
                    .unwrap_or_else(|| DEFAULT_HOST.to_string()),
            ),
        });
        config.https = Some(HttpsConfig::default());
    }

    if config.port.is_none() {
        config.port = Some(
            config
                .http
                .as_ref()
                .map(|http| http.port)
                .unwrap_or(DEFAULT_PORT),
        );
    }

    if config.host.is_none() {
        config.host = Some(
            config
                .http
                .as_ref()
                .and_then(|http| http.host.clone())
                .unwrap_or_else(|| DEFAULT_HOST.to_string()),
        );
    }

    config.ensure_builtin_endpoint_routing();
}

pub fn load_or_init_config(port_override: Option<u16>) -> Result<(GatewayPaths, GatewayConfig)> {
    let paths = resolve_paths()?;
    fs::create_dir_all(&paths.home_dir)
        .with_context(|| format!("创建目录失败: {}", paths.home_dir.display()))?;
    fs::create_dir_all(&paths.data_dir)
        .with_context(|| format!("创建目录失败: {}", paths.data_dir.display()))?;
    fs::create_dir_all(&paths.log_dir)
        .with_context(|| format!("创建目录失败: {}", paths.log_dir.display()))?;

    if !paths.config_path.exists() {
        let config = GatewayConfig::default();
        let data = serde_json::to_string_pretty(&config)?;
        fs::write(&paths.config_path, data)
            .with_context(|| format!("写入默认配置失败: {}", paths.config_path.display()))?;
    }

    let raw = fs::read_to_string(&paths.config_path)
        .with_context(|| format!("读取配置失败: {}", paths.config_path.display()))?;
    let mut config: GatewayConfig = serde_json::from_str(&raw)
        .with_context(|| format!("解析配置失败: {}", paths.config_path.display()))?;
    apply_protocol_migration(&mut config);

    if let Some(port) = port_override {
        if let Some(http) = config.http.as_mut() {
            http.port = port;
        }
        config.port = Some(port);
    }

    config.validate()?;
    Ok((paths, config))
}

pub fn save_config(paths: &GatewayPaths, config: &GatewayConfig) -> Result<()> {
    let data = serde_json::to_vec_pretty(config)?;
    write_file_atomically(&paths.config_path, &data)
}

/// Writes `data` to a uniquely named temporary file in the destination
/// directory, fsyncs it, and atomically renames it over `path`. Concurrent
/// writers therefore never interleave bytes inside the same temp file, and a
/// crash mid-write leaves the previous file intact. The parent directory is
/// fsynced on Unix so the rename itself survives a power loss.
fn write_file_atomically(path: &Path, data: &[u8]) -> Result<()> {
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.json");
    let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let temp_path = parent.join(format!(
        ".{file_name}.{}.{}.{}.tmp",
        std::process::id(),
        nanos,
        unique
    ));

    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .with_context(|| format!("创建临时配置文件失败: {}", temp_path.display()))?;
        file.write_all(data)
            .with_context(|| format!("写入配置失败: {}", temp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("同步配置失败: {}", temp_path.display()))?;
        drop(file);
        fs::rename(&temp_path, path).with_context(|| {
            format!(
                "替换配置失败: {} -> {}",
                temp_path.display(),
                path.display()
            )
        })?;
        Ok(())
    })();

    if let Err(error) = result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }

    #[cfg(unix)]
    {
        // Best-effort: the rename is already visible; syncing the directory
        // makes the new directory entry durable too.
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn routing_config_without_protocol_maps_stays_backward_compatible() {
        // Configs and presets written by older versions have no
        // `modelRoutesByProtocol`; they must load with empty family maps and
        // keep routing through the shared map.
        let routing: EndpointRoutingConfig = serde_json::from_value(serde_json::json!({
            "modelRoutes": { "a": "p:x" }
        }))
        .expect("legacy routing config");
        assert!(routing.model_routes_by_protocol.is_empty());
        assert_eq!(
            routing.model_routes.get("a").map(String::as_str),
            Some("p:x")
        );

        let preset: RoutingPreset = serde_json::from_value(serde_json::json!({
            "name": "legacy",
            "modelRoutes": { "a": "p:x" },
            "createdAt": 1
        }))
        .expect("legacy preset");
        assert!(preset.model_routes_by_protocol.is_empty());

        // Empty family maps are omitted from serialized output so existing
        // config files stay tidy; scoped maps round-trip when present.
        let serialized = serde_json::to_value(&routing).expect("serialize routing");
        assert!(serialized.get("modelRoutesByProtocol").is_none());

        let scoped: EndpointRoutingConfig = serde_json::from_value(serde_json::json!({
            "modelRoutes": { "a": "p:x" },
            "modelRoutesByProtocol": {
                "anthropic": { "a": "p:claude" },
                "openai": { "a": "p:gpt" }
            }
        }))
        .expect("scoped routing config");
        assert_eq!(
            scoped
                .model_routes_by_protocol
                .for_protocol(crate::provider::ProviderProtocol::AnthropicMessages)
                .get("a")
                .map(String::as_str),
            Some("p:claude")
        );
        assert_eq!(
            scoped
                .model_routes_by_protocol
                .for_protocol(crate::provider::ProviderProtocol::OpenAiResponses)
                .get("a")
                .map(String::as_str),
            Some("p:gpt")
        );
    }

    fn resolve_paths_from_pairs(pairs: &[(&str, &str)]) -> Result<GatewayPaths> {
        let vars = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), OsString::from(value)))
            .collect::<HashMap<_, _>>();
        resolve_paths_with_env(|key| vars.get(key).cloned())
    }

    fn test_paths(label: &str) -> GatewayPaths {
        let home_dir = std::env::temp_dir().join(format!(
            "cc-gw2-config-tests-{label}-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        fs::create_dir_all(home_dir.join("data")).expect("create data dir");
        fs::create_dir_all(home_dir.join("logs")).expect("create log dir");
        GatewayPaths {
            config_path: home_dir.join("config.json"),
            data_dir: home_dir.join("data"),
            db_path: home_dir.join("data/gateway.db"),
            log_dir: home_dir.join("logs"),
            home_dir,
        }
    }

    #[test]
    fn apply_protocol_migration_preserves_legacy_port_and_host() {
        let mut config = GatewayConfig {
            http: None,
            https: None,
            port: Some(4999),
            host: Some("0.0.0.0".to_string()),
            ..GatewayConfig::default()
        };

        apply_protocol_migration(&mut config);

        assert_eq!(config.http.as_ref().map(|http| http.port), Some(4999));
        assert_eq!(
            config.http.as_ref().and_then(|http| http.host.as_deref()),
            Some("0.0.0.0")
        );
        assert_eq!(config.port, Some(4999));
        assert_eq!(config.host.as_deref(), Some("0.0.0.0"));
    }

    #[test]
    fn resolve_paths_prefers_explicit_cc_gw_home() {
        let paths = resolve_paths_from_pairs(&[
            ("CC_GW_HOME", "C:\\cc-gw-data"),
            ("HOME", "C:\\Users\\user"),
            ("USERPROFILE", "C:\\Users\\other"),
        ])
        .expect("resolve paths");

        assert_eq!(paths.home_dir, PathBuf::from("C:\\cc-gw-data"));
        assert_eq!(
            paths.config_path,
            PathBuf::from("C:\\cc-gw-data").join("config.json")
        );
    }

    #[test]
    fn resolve_paths_uses_userprofile_when_home_is_missing() {
        let paths = resolve_paths_from_pairs(&[("USERPROFILE", "C:\\Users\\w00836447")])
            .expect("resolve paths");

        assert_eq!(
            paths.home_dir,
            PathBuf::from("C:\\Users\\w00836447").join(".cc-gw")
        );
        assert_eq!(paths.data_dir, paths.home_dir.join("data"));
    }

    #[test]
    fn resolve_paths_uses_homedrive_and_homepath_when_profile_is_missing() {
        let paths =
            resolve_paths_from_pairs(&[("HOMEDRIVE", "C:"), ("HOMEPATH", "\\Users\\w00836447")])
                .expect("resolve paths");

        assert_eq!(
            paths.home_dir,
            PathBuf::from("C:")
                .join("\\Users\\w00836447")
                .join(".cc-gw")
        );
    }

    #[test]
    fn save_config_atomically_replaces_previous_longer_contents() {
        let paths = test_paths("atomic-save");
        fs::write(
            &paths.config_path,
            r#"{"logLevel":"very-very-long-legacy-value-that-should-disappear-completely"}"#,
        )
        .expect("write initial config");

        let config = GatewayConfig {
            log_level: Some("info".to_string()),
            ..GatewayConfig::default()
        };
        save_config(&paths, &config).expect("save config");

        let raw = fs::read_to_string(&paths.config_path).expect("read saved config");
        let parsed: GatewayConfig = serde_json::from_str(&raw).expect("parse saved config");
        assert_eq!(parsed.log_level.as_deref(), Some("info"));
        assert!(!raw.contains("very-very-long-legacy-value"));

        let _ = fs::remove_dir_all(paths.home_dir);
    }

    #[test]
    fn save_config_omits_legacy_request_and_response_logging_flags() {
        let paths = test_paths("omit-legacy-logging-flags");
        let config = GatewayConfig::default();

        save_config(&paths, &config).expect("save config");

        let raw = fs::read_to_string(&paths.config_path).expect("read saved config");
        assert!(!raw.contains("requestLogging"));
        assert!(!raw.contains("responseLogging"));

        let _ = fs::remove_dir_all(paths.home_dir);
    }

    #[test]
    fn new_install_defaults_to_metadata_only_payload_capture() {
        let config = GatewayConfig::default();

        assert_eq!(config.store_request_payloads, Some(false));
        assert_eq!(config.store_response_payloads, Some(false));
        assert_eq!(config.store_payloads, None);
        // Fresh configs must persist explicit `false` rather than omitting the
        // fields: omission means "legacy config, keep the old capture-on
        // behavior" at runtime.
        let serialized = serde_json::to_value(&config).expect("serialize default config");
        assert_eq!(
            serialized.get("storeRequestPayloads"),
            Some(&serde_json::Value::Bool(false))
        );
        assert_eq!(
            serialized.get("storeResponsePayloads"),
            Some(&serde_json::Value::Bool(false))
        );
    }

    #[test]
    fn legacy_config_without_payload_fields_stays_distinguishable_from_new_defaults() {
        // Field-level serde defaults must win over the container default so a
        // pre-payload-switch config deserializes to `None` (legacy capture-on)
        // instead of inheriting the new `Some(false)` default.
        let config: GatewayConfig = serde_json::from_value(serde_json::json!({
            "providers": []
        }))
        .expect("legacy config");

        assert_eq!(config.store_request_payloads, None);
        assert_eq!(config.store_response_payloads, None);
        assert_eq!(config.store_payloads, None);
    }

    #[test]
    fn explicit_payload_flags_round_trip_through_config_json() {
        let config: GatewayConfig = serde_json::from_value(serde_json::json!({
            "providers": [],
            "storeRequestPayloads": false,
            "storeResponsePayloads": true,
            "storePayloads": false
        }))
        .expect("explicit config");

        assert_eq!(config.store_request_payloads, Some(false));
        assert_eq!(config.store_response_payloads, Some(true));
        assert_eq!(config.store_payloads, Some(false));
    }

    #[test]
    fn validate_for_save_accepts_well_formed_billing() {
        let mut config = GatewayConfig::default();
        config.billing.display_currency = Some("CNY".to_string());
        config.billing.rates.insert("USD".to_string(), 7.15);
        config.billing.model_prices.insert(
            "acme:stub-model".to_string(),
            ModelPriceOverride {
                currency: "usd".to_string(),
                input: 1.5,
                output: 0.0,
                cache_read: 0.2,
                cache_creation: 0.0,
                cache_write_30m: None,
                cache_write_12h: None,
                label: None,
            },
        );
        config.validate_for_save().expect("billing config valid");
    }

    #[test]
    fn validate_for_save_rejects_bad_billing_display_currency() {
        let mut config = GatewayConfig::default();
        config.billing.display_currency = Some("EUR".to_string());
        let error = config
            .validate_for_save()
            .expect_err("bad display currency");
        assert!(error.to_string().contains("展示货币无效"));
    }

    #[test]
    fn validate_for_save_rejects_bad_billing_rates() {
        let mut config = GatewayConfig::default();
        config.billing.rates.insert("".to_string(), 7.0);
        assert!(
            config
                .validate_for_save()
                .expect_err("empty rate code")
                .to_string()
                .contains("空源币代码")
        );

        let mut config = GatewayConfig::default();
        config.billing.rates.insert("USD".to_string(), 0.0);
        assert!(
            config
                .validate_for_save()
                .expect_err("zero rate")
                .to_string()
                .contains("汇率")
        );

        let mut config = GatewayConfig::default();
        config.billing.rates.insert("USD".to_string(), f64::NAN);
        assert!(
            config
                .validate_for_save()
                .expect_err("NaN rate")
                .to_string()
                .contains("汇率")
        );
    }

    #[test]
    fn validate_for_save_rejects_bad_billing_price_overrides() {
        let mut config = GatewayConfig::default();
        config.billing.model_prices.insert(
            "  ".to_string(),
            ModelPriceOverride {
                currency: "USD".to_string(),
                input: 1.0,
                output: 1.0,
                cache_read: 0.0,
                cache_creation: 0.0,
                cache_write_30m: None,
                cache_write_12h: None,
                label: None,
            },
        );
        assert!(
            config
                .validate_for_save()
                .expect_err("blank override key")
                .to_string()
                .contains("空键")
        );

        let mut config = GatewayConfig::default();
        config.billing.model_prices.insert(
            "stub-model".to_string(),
            ModelPriceOverride {
                currency: "EUR".to_string(),
                input: 1.0,
                output: 1.0,
                cache_read: 0.0,
                cache_creation: 0.0,
                cache_write_30m: None,
                cache_write_12h: None,
                label: None,
            },
        );
        assert!(
            config
                .validate_for_save()
                .expect_err("bad override currency")
                .to_string()
                .contains("币种无效")
        );

        let mut config = GatewayConfig::default();
        config.billing.model_prices.insert(
            "stub-model".to_string(),
            ModelPriceOverride {
                currency: "USD".to_string(),
                input: -1.0,
                output: 1.0,
                cache_read: 0.0,
                cache_creation: 0.0,
                cache_write_30m: None,
                cache_write_12h: None,
                label: None,
            },
        );
        assert!(
            config
                .validate_for_save()
                .expect_err("negative price")
                .to_string()
                .contains("输入价")
        );

        let mut config = GatewayConfig::default();
        config.billing.model_prices.insert(
            "stub-model".to_string(),
            ModelPriceOverride {
                currency: "USD".to_string(),
                input: 1.0,
                output: 1.0,
                cache_read: 0.0,
                cache_creation: 0.0,
                cache_write_30m: Some(-1.0),
                cache_write_12h: None,
                label: None,
            },
        );
        assert!(
            config
                .validate_for_save()
                .expect_err("negative tier price")
                .to_string()
                .contains("30 分钟")
        );
    }

    #[test]
    fn validate_rejects_duplicate_provider_ids() {
        let config = GatewayConfig {
            providers: vec![
                ProviderConfig {
                    id: "mock".to_string(),
                    base_url: "https://mock.example.com".to_string(),
                    ..ProviderConfig::default()
                },
                ProviderConfig {
                    id: "mock".to_string(),
                    base_url: "https://mock-2.example.com".to_string(),
                    ..ProviderConfig::default()
                },
            ],
            ..GatewayConfig::default()
        };

        let error = config.validate().expect_err("duplicate provider id");
        assert!(error.to_string().contains("Provider ID 重复"));
    }

    #[test]
    fn validate_allows_stale_route_targets_on_startup() {
        let mut config = GatewayConfig {
            providers: vec![ProviderConfig {
                id: "mock-openai".to_string(),
                base_url: "https://mock.example.com".to_string(),
                ..ProviderConfig::default()
            }],
            ..GatewayConfig::default()
        };
        config
            .endpoint_routing
            .get_mut("openai")
            .unwrap()
            .model_routes
            .insert(
                "client-model".to_string(),
                "missing:upstream-model".to_string(),
            );

        config
            .validate()
            .expect("startup validation tolerates stale route");
    }

    #[test]
    fn validate_for_save_rejects_out_of_range_stream_idle_timeout() {
        let mut config = GatewayConfig::default();
        config.upstream_stream_idle_timeout_seconds = Some(0);
        let error = config.validate_for_save().expect_err("zero idle timeout");
        assert!(
            error.to_string().contains("空闲超时秒数必须在 1-86400"),
            "unexpected error: {error}"
        );

        config.upstream_stream_idle_timeout_seconds = Some(86_401);
        let error = config
            .validate_for_save()
            .expect_err("idle timeout above ceiling");
        assert!(
            error.to_string().contains("空闲超时秒数必须在 1-86400"),
            "unexpected error: {error}"
        );

        config.upstream_stream_idle_timeout_seconds = Some(1);
        config
            .validate_for_save()
            .expect("in-range idle timeout is accepted");
    }

    #[test]
    fn validate_for_save_rejects_route_targets_with_missing_provider_prefix() {
        let mut config = GatewayConfig {
            providers: vec![ProviderConfig {
                id: "mock-openai".to_string(),
                base_url: "https://mock.example.com".to_string(),
                ..ProviderConfig::default()
            }],
            ..GatewayConfig::default()
        };
        config
            .endpoint_routing
            .get_mut("openai")
            .unwrap()
            .model_routes
            .insert(
                "client-model".to_string(),
                "missing:upstream-model".to_string(),
            );

        let error = config.validate_for_save().expect_err("missing provider");
        assert!(error.to_string().contains("不存在的 Provider"));
    }

    #[test]
    fn validate_allows_provider_qualified_unregistered_model_targets() {
        let mut config = GatewayConfig {
            providers: vec![ProviderConfig {
                id: "mock-openai".to_string(),
                base_url: "https://mock.example.com".to_string(),
                ..ProviderConfig::default()
            }],
            ..GatewayConfig::default()
        };
        config
            .endpoint_routing
            .get_mut("openai")
            .unwrap()
            .model_routes
            .insert(
                "client-model".to_string(),
                "mock-openai:upstream-unregistered-model".to_string(),
            );

        config.validate_for_save().expect("valid route target");
    }

    fn upstream_provider(id: &str, model: &str) -> ProviderConfig {
        ProviderConfig {
            id: id.to_string(),
            label: id.to_string(),
            base_url: format!("https://{id}.example.com"),
            default_model: Some(model.to_string()),
            models: vec![ProviderModelConfig {
                id: model.to_string(),
                label: None,
                ..ProviderModelConfig::default()
            }],
            provider_type: Some("openai".to_string()),
            ..ProviderConfig::default()
        }
    }

    fn aggregate_provider(id: &str, targets: &[&str]) -> ProviderConfig {
        ProviderConfig {
            id: id.to_string(),
            label: id.to_string(),
            provider_type: Some(AGGREGATE_PROVIDER_TYPE.to_string()),
            models: vec![ProviderModelConfig {
                id: "glm-5.1".to_string(),
                label: None,
                members: Some(
                    targets
                        .iter()
                        .map(|target| AggregateMemberConfig {
                            target: target.to_string(),
                        })
                        .collect(),
                ),
                ..ProviderModelConfig::default()
            }],
            ..ProviderConfig::default()
        }
    }

    #[test]
    fn validate_for_save_accepts_well_formed_aggregate_provider() {
        let config = GatewayConfig {
            providers: vec![
                aggregate_provider("team", &["p1:glm-4.7", "p2:gpt-4o", "p1:*"]),
                upstream_provider("p1", "glm-4.7"),
                upstream_provider("p2", "gpt-4o"),
            ],
            ..GatewayConfig::default()
        };

        config
            .validate_for_save()
            .expect("valid aggregate provider");
    }

    #[test]
    fn validate_for_save_rejects_members_on_non_aggregate_providers() {
        let config = GatewayConfig {
            providers: vec![
                aggregate_provider("p1", &["p2:m"]),
                upstream_provider("p2", "m"),
            ],
            ..GatewayConfig::default()
        };
        let mut config = config;
        config.providers[0].provider_type = Some("openai".to_string());

        let error = config.validate_for_save().expect_err("members on upstream");
        assert!(
            error.to_string().contains("仅支持聚合类型"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn validate_for_save_rejects_aggregate_model_without_members() {
        let config = GatewayConfig {
            providers: vec![
                {
                    let mut provider = aggregate_provider("team", &["p1:m"]);
                    provider.models[0].members = None;
                    provider
                },
                upstream_provider("p1", "m"),
            ],
            ..GatewayConfig::default()
        };

        let error = config.validate_for_save().expect_err("missing members");
        assert!(
            error.to_string().contains("未配置后端成员"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn validate_for_save_rejects_dangling_and_nested_members() {
        let dangling = GatewayConfig {
            providers: vec![aggregate_provider("team", &["gone:m"])],
            ..GatewayConfig::default()
        };
        let error = dangling.validate_for_save().expect_err("dangling member");
        assert!(
            error.to_string().contains("不存在的 Provider: gone"),
            "unexpected error: {error}"
        );

        let nested = GatewayConfig {
            providers: vec![
                aggregate_provider("team", &["other:glm-5.1"]),
                aggregate_provider("other", &["team:glm-5.1"]),
            ],
            ..GatewayConfig::default()
        };
        let error = nested.validate_for_save().expect_err("nested aggregate");
        assert!(
            error.to_string().contains("不支持嵌套聚合"),
            "unexpected error: {error}"
        );

        let malformed = GatewayConfig {
            providers: vec![
                aggregate_provider("team", &["p1"]),
                upstream_provider("p1", "m"),
            ],
            ..GatewayConfig::default()
        };
        let error = malformed.validate_for_save().expect_err("malformed target");
        assert!(
            error.to_string().contains("必须形如 providerId:modelId"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn validate_for_save_rejects_out_of_range_failover_values() {
        let mut config = GatewayConfig {
            providers: vec![
                aggregate_provider("team", &["p1:m"]),
                upstream_provider("p1", "m"),
            ],
            ..GatewayConfig::default()
        };
        config.providers[0].models[0].failover = Some(FailoverPolicyConfig {
            consecutive_failures: Some(0),
            cooldown_seconds: Some(1),
            failure_window_seconds: Some(1),
            trigger_status_codes: None,
        });
        let error = config.validate_for_save().expect_err("zero threshold");
        assert!(
            error.to_string().contains("连续失败阈值必须 ≥ 1"),
            "unexpected error: {error}"
        );

        config.providers[0].models[0].failover = Some(FailoverPolicyConfig {
            consecutive_failures: Some(1),
            cooldown_seconds: Some(100_000),
            failure_window_seconds: Some(1),
            trigger_status_codes: None,
        });
        let error = config
            .validate_for_save()
            .expect_err("cooldown out of range");
        assert!(
            error.to_string().contains("冷却秒数必须在 1-86400"),
            "unexpected error: {error}"
        );

        config.providers[0].models[0].failover = Some(FailoverPolicyConfig {
            consecutive_failures: Some(1),
            cooldown_seconds: Some(60),
            failure_window_seconds: Some(1),
            trigger_status_codes: Some(vec!["999".to_string()]),
        });
        let error = config.validate_for_save().expect_err("bad trigger code");
        assert!(
            error.to_string().contains("触发状态码必须形如"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn validate_startup_tolerates_broken_aggregate_members() {
        // Consistent with route targets: startup validation stays tolerant of
        // dangling references (e.g. config edited by hand); only saves are
        // strict, and expand_route_plan skips dead members at runtime.
        let config = GatewayConfig {
            providers: vec![aggregate_provider("team", &["gone:m"])],
            ..GatewayConfig::default()
        };

        config
            .validate()
            .expect("startup tolerates dangling member");
    }

    fn multi_surface_provider() -> ProviderConfig {
        ProviderConfig {
            id: "dual".to_string(),
            label: "Dual".to_string(),
            base_url: "https://primary.example.com/v1".to_string(),
            api_key: Some("legacy-key".to_string()),
            provider_type: Some("openai".to_string()),
            endpoints: vec![
                ProviderEndpointConfig {
                    id: "anthropic-surface".to_string(),
                    label: Some("Anthropic surface".to_string()),
                    protocol: "anthropic".to_string(),
                    base_url: "https://anthropic.example.com/api".to_string(),
                },
                ProviderEndpointConfig {
                    id: "openai-surface".to_string(),
                    label: None,
                    protocol: "openai".to_string(),
                    base_url: "https://openai.example.com/v1".to_string(),
                },
            ],
            keys: vec![
                ProviderKeyConfig {
                    id: "primary".to_string(),
                    label: Some("主力".to_string()),
                    value: "key-a".to_string(),
                    active: Some(false),
                    ..Default::default()
                },
                ProviderKeyConfig {
                    id: "backup".to_string(),
                    label: None,
                    value: "key-b".to_string(),
                    active: Some(true),
                    ..Default::default()
                },
            ],
            ..ProviderConfig::default()
        }
    }

    #[test]
    fn effective_for_protocol_prefers_matching_endpoint() {
        let provider = multi_surface_provider();

        // Anthropic request → native anthropic surface, no conversion.
        let anthropic_view =
            provider.effective_for_protocol(crate::provider::ProviderProtocol::AnthropicMessages);
        assert_eq!(anthropic_view.base_url, "https://anthropic.example.com/api");
        assert_eq!(anthropic_view.provider_type.as_deref(), Some("anthropic"));

        // OpenAI chat request → native openai surface.
        let openai_view = provider
            .effective_for_protocol(crate::provider::ProviderProtocol::OpenAiChatCompletions);
        assert_eq!(openai_view.base_url, "https://openai.example.com/v1");
        assert_eq!(openai_view.provider_type.as_deref(), Some("openai"));
    }

    #[test]
    fn effective_for_protocol_falls_back_to_primary_surface() {
        let provider = multi_surface_provider();
        // No openai-responses endpoint exists → primary surface stays and the
        // proxy will convert.
        let view =
            provider.effective_for_protocol(crate::provider::ProviderProtocol::OpenAiResponses);
        assert_eq!(view.base_url, "https://primary.example.com/v1");
        assert_eq!(view.provider_type.as_deref(), Some("openai"));
    }

    #[test]
    fn effective_for_protocol_strips_anthropic_version_hint_for_openai_surface() {
        let mut provider = multi_surface_provider();
        provider
            .extra_headers
            .insert("anthropic-version".to_string(), "2023-06-01".to_string());
        let view = provider
            .effective_for_protocol(crate::provider::ProviderProtocol::OpenAiChatCompletions);
        // The endpoint's protocol wins over the header heuristic.
        assert!(
            !view
                .extra_headers
                .keys()
                .any(|key| key.eq_ignore_ascii_case("anthropic-version")),
            "anthropic-version must not leak into an openai-surface view"
        );
        // …but an anthropic surface keeps it.
        let anthropic_view =
            provider.effective_for_protocol(crate::provider::ProviderProtocol::AnthropicMessages);
        assert!(
            anthropic_view
                .extra_headers
                .contains_key("anthropic-version")
        );
    }

    #[test]
    fn effective_for_protocol_applies_active_named_key() {
        let provider = multi_surface_provider();
        let view = provider
            .effective_for_protocol(crate::provider::ProviderProtocol::OpenAiChatCompletions);
        assert_eq!(view.api_key.as_deref(), Some("key-b"));
    }

    #[test]
    fn effective_provider_key_selection_rules() {
        let first_active = vec![
            ProviderKeyConfig {
                id: "a".to_string(),
                value: "va".to_string(),
                active: Some(false),
                ..Default::default()
            },
            ProviderKeyConfig {
                id: "b".to_string(),
                value: "vb".to_string(),
                active: Some(true),
                ..Default::default()
            },
        ];
        assert_eq!(
            effective_provider_key(&first_active).map(|k| k.id.as_str()),
            Some("b")
        );

        // Several marked active → the first marked one wins.
        let multi_active = vec![
            ProviderKeyConfig {
                id: "a".to_string(),
                value: "va".to_string(),
                active: Some(true),
                ..Default::default()
            },
            ProviderKeyConfig {
                id: "b".to_string(),
                value: "vb".to_string(),
                active: Some(true),
                ..Default::default()
            },
        ];
        assert_eq!(
            effective_provider_key(&multi_active).map(|k| k.id.as_str()),
            Some("a")
        );

        // None marked → the first entry wins.
        let unmarked = vec![
            ProviderKeyConfig {
                id: "a".to_string(),
                value: "va".to_string(),
                ..Default::default()
            },
            ProviderKeyConfig {
                id: "b".to_string(),
                value: "vb".to_string(),
                ..Default::default()
            },
        ];
        assert_eq!(
            effective_provider_key(&unmarked).map(|k| k.id.as_str()),
            Some("a")
        );

        // Empty array → no named key; legacy api_key stays authoritative.
        assert!(effective_provider_key(&[]).is_none());
    }

    #[test]
    fn effective_for_protocol_leaves_legacy_provider_untouched() {
        let provider = ProviderConfig {
            id: "legacy".to_string(),
            label: "Legacy".to_string(),
            base_url: "https://legacy.example.com/v1".to_string(),
            api_key: Some("legacy-key".to_string()),
            provider_type: Some("anthropic".to_string()),
            ..ProviderConfig::default()
        };
        let view = provider
            .effective_for_protocol(crate::provider::ProviderProtocol::OpenAiChatCompletions);
        assert_eq!(view.base_url, provider.base_url);
        assert_eq!(view.provider_type, provider.provider_type);
        assert_eq!(view.api_key, provider.api_key);
    }

    #[test]
    fn provider_config_deserializes_legacy_json_without_new_fields() {
        let json = r#"{
            "id": "legacy",
            "label": "Legacy",
            "baseUrl": "https://legacy.example.com/v1",
            "apiKey": "sk-legacy",
            "type": "openai"
        }"#;
        let provider: ProviderConfig = serde_json::from_str(json).expect("parse legacy provider");
        assert!(provider.endpoints.is_empty());
        assert!(provider.keys.is_empty());
        assert_eq!(provider.balance_adapter, None);
    }

    #[test]
    fn provider_config_roundtrips_new_surfaces() {
        let provider = multi_surface_provider();
        let json = serde_json::to_string(&provider).expect("serialize provider");
        let parsed: ProviderConfig = serde_json::from_str(&json).expect("parse provider");
        assert_eq!(parsed.endpoints, provider.endpoints);
        assert_eq!(parsed.keys, provider.keys);
        assert_eq!(parsed.balance_adapter, provider.balance_adapter);
    }

    #[test]
    fn validate_for_save_rejects_gemini_routes_to_non_native_providers() {
        let mut gemini = upstream_provider("gemini-upstream", "gemini-2.5-pro");
        gemini.provider_type = Some("gemini".to_string());
        let mut config = GatewayConfig {
            providers: vec![gemini, upstream_provider("openai-upstream", "gpt-4o")],
            ..GatewayConfig::default()
        };
        config
            .endpoint_routing
            .get_mut("gemini")
            .expect("built-in gemini routing")
            .model_routes
            .insert(
                "client-model".to_string(),
                "gemini-upstream:gemini-2.5-pro".to_string(),
            );
        config
            .validate_for_save()
            .expect("native gemini route target");

        config
            .endpoint_routing
            .get_mut("gemini")
            .unwrap()
            .model_routes
            .insert(
                "client-model".to_string(),
                "openai-upstream:gpt-4o".to_string(),
            );
        let error = config
            .validate_for_save()
            .expect_err("non-native gemini route target");
        assert!(
            error.to_string().contains("Gemini 路由目标"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn validate_for_save_rejects_broken_surfaces() {
        let base = || GatewayConfig {
            providers: vec![multi_surface_provider()],
            ..GatewayConfig::default()
        };

        // Happy path validates.
        base()
            .validate_for_save()
            .expect("valid multi-surface provider");

        // Duplicate endpoint ids.
        let mut config = base();
        config.providers[0].endpoints[1].id = "anthropic-surface".to_string();
        assert!(
            config
                .validate_for_save()
                .is_err_and(|error| error.to_string().contains("端点 id 重复"))
        );

        // Unknown protocol marker.
        let mut config = base();
        config.providers[0].endpoints[0].protocol = "grpc".to_string();
        assert!(
            config
                .validate_for_save()
                .is_err_and(|error| error.to_string().contains("协议无效"))
        );

        // Non-http endpoint baseUrl.
        let mut config = base();
        config.providers[0].endpoints[0].base_url = "ftp://nope".to_string();
        assert!(
            config
                .validate_for_save()
                .is_err_and(|error| error.to_string().contains("baseUrl"))
        );

        // Duplicate key ids.
        let mut config = base();
        config.providers[0].keys[1].id = "primary".to_string();
        assert!(
            config
                .validate_for_save()
                .is_err_and(|error| error.to_string().contains("密钥 id 重复"))
        );

        // Empty key value (would authenticate with `Bearer `).
        let mut config = base();
        config.providers[0].keys[1].value = "  ".to_string();
        assert!(
            config
                .validate_for_save()
                .is_err_and(|error| error.to_string().contains("未填写密钥值"))
        );

        // Unknown balance adapter.
        let mut config = base();
        config.providers[0].balance_adapter = Some("acme".to_string());
        assert!(
            config
                .validate_for_save()
                .is_err_and(|error| error.to_string().contains("余额适配器无效"))
        );

        // Aggregate providers are virtual — surfaces would be silently
        // ignored at request time, so they are rejected at save.
        let mut config = base();
        config.providers[0].provider_type = Some(AGGREGATE_PROVIDER_TYPE.to_string());
        assert!(
            config
                .validate_for_save()
                .is_err_and(|error| error.to_string().contains("聚合 Provider"))
        );

        let mut config = base();
        config.providers[0].provider_type = Some(AGGREGATE_PROVIDER_TYPE.to_string());
        config.providers[0].endpoints.clear();
        config.providers[0].keys.clear();
        config.providers[0].balance_adapter = Some("deepseek".to_string());
        assert!(
            config
                .validate_for_save()
                .is_err_and(|error| error.to_string().contains("聚合 Provider"))
        );
    }

    #[test]
    fn validate_for_save_rejects_custom_endpoint_ids_reserved_for_builtins() {
        for id in ["anthropic", "openai", "gemini"] {
            let mut config = GatewayConfig::default();
            config.custom_endpoints.push(CustomEndpointConfig {
                id: id.to_string(),
                label: id.to_string(),
                paths: vec![EndpointPathConfig {
                    path: format!("/{id}-custom"),
                    protocol: "openai".to_string(),
                }],
                ..CustomEndpointConfig::default()
            });
            let error = config
                .validate_for_save()
                .expect_err("built-in endpoint id must be reserved");
            assert!(
                error.to_string().contains("内置端点名"),
                "unexpected error for {id}: {error}"
            );
        }
    }

    #[test]
    fn ensure_builtin_endpoint_routing_skips_non_native_defaults() {
        let mut gemini = upstream_provider("gemini-up", "gemini-2.5-pro");
        gemini.provider_type = Some("gemini".to_string());
        let mut config = GatewayConfig::default();
        config.providers = vec![upstream_provider("openai-up", "gpt-4o"), gemini];
        config.defaults.completion = Some("openai-up:gpt-4o".to_string());
        config.defaults.reasoning = Some("gemini-up:gemini-2.5-pro".to_string());
        config.defaults.background = Some("bare-model".to_string());
        let threshold = config.defaults.long_context_threshold;
        // Simulate a legacy config that predates the built-in Gemini slot.
        config.endpoint_routing.remove("gemini");

        config.ensure_builtin_endpoint_routing();

        let routing = config
            .endpoint_routing
            .get("gemini")
            .expect("gemini routing slot");
        // Explicit non-native target is dropped; native and bare targets carry.
        assert_eq!(routing.defaults.completion, None);
        assert_eq!(
            routing.defaults.reasoning.as_deref(),
            Some("gemini-up:gemini-2.5-pro")
        );
        assert_eq!(routing.defaults.background.as_deref(), Some("bare-model"));
        assert_eq!(routing.defaults.long_context_threshold, threshold);
        config
            .validate_for_save()
            .expect("filtered gemini defaults validate");
    }

    #[test]
    fn endpoint_view_never_inherits_absolute_url_mode() {
        let mut provider = multi_surface_provider();
        // Huawei-style primary: base URL is a complete chat URL used verbatim.
        provider.use_absolute_url = Some(true);
        let view = provider.endpoint_view(&provider.endpoints[0]);
        assert_eq!(view.base_url, "https://anthropic.example.com/api");
        // Endpoint bases are surface bases — the proxy must append the
        // protocol path instead of POSTing the bare endpoint root.
        assert_eq!(view.use_absolute_url, None);
        // The primary surface keeps its own mode untouched.
        assert_eq!(provider.use_absolute_url, Some(true));
    }

    fn secret_provider() -> ProviderConfig {
        ProviderConfig {
            id: "secret-provider".to_string(),
            label: "Secret Provider".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            provider_type: Some("openai".to_string()),
            default_model: Some("gpt-test".to_string()),
            api_key: Some("sk-live-legacy".to_string()),
            keys: vec![
                ProviderKeyConfig {
                    id: "main".to_string(),
                    label: None,
                    value: "sk-live-named".to_string(),
                    active: Some(true),
                    ..Default::default()
                },
                ProviderKeyConfig {
                    id: "backup".to_string(),
                    label: None,
                    value: "sk-live-backup".to_string(),
                    active: None,
                    ..Default::default()
                },
            ],
            extra_headers: [
                ("Authorization".to_string(), "Bearer hdr-secret".to_string()),
                ("X-Trace".to_string(), "trace-visible".to_string()),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        }
    }

    fn config_with_secret_provider() -> GatewayConfig {
        GatewayConfig {
            providers: vec![secret_provider()],
            ..Default::default()
        }
    }

    #[test]
    fn web_config_redacts_every_provider_secret() {
        let current = config_with_secret_provider();
        let web = current.sanitize_for_web();
        let json = serde_json::to_string(&web).expect("serialize web config");

        for secret in [
            "sk-live-legacy",
            "sk-live-named",
            "sk-live-backup",
            "hdr-secret",
        ] {
            assert!(
                !json.contains(secret),
                "cleartext secret {secret} leaked into {json}"
            );
        }
        assert!(json.contains(REDACTED_SECRET));
        // Request-only flags never serialize.
        assert!(!json.contains("clearApiKey"));

        let provider = &web.providers[0];
        assert!(provider.api_key_configured);
        assert_eq!(provider.api_key.as_deref(), Some(REDACTED_SECRET));
        assert!(
            provider
                .keys
                .iter()
                .all(|key| key.configured && key.value == REDACTED_SECRET),
            "every stored named key should be marked configured and redacted"
        );
        // Non-sensitive headers are display values, not credentials.
        assert_eq!(
            provider.extra_headers.get("X-Trace").map(String::as_str),
            Some("trace-visible")
        );
        // Redaction is a read-side projection; the live config keeps its keys.
        assert_eq!(
            current.providers[0].api_key.as_deref(),
            Some("sk-live-legacy")
        );
        assert_eq!(current.providers[0].keys[0].value, "sk-live-named");
    }

    #[test]
    fn merge_redacted_secrets_keeps_blank_and_sentinel_values() {
        let current = config_with_secret_provider();
        let mut incoming = current.sanitize_for_web();
        {
            let provider = &mut incoming.providers[0];
            // Omitted legacy key + blank/sentinel named keys + sentinel header
            // all mean "keep what is stored".
            provider.api_key = None;
            provider.keys[0].value.clear();
            provider.keys[1].value = REDACTED_SECRET.to_string();
            provider
                .extra_headers
                .insert("Authorization".to_string(), REDACTED_SECRET.to_string());
            provider
                .extra_headers
                .insert("x-api-key".to_string(), REDACTED_SECRET.to_string());
        }

        incoming.merge_redacted_secrets(&current);
        let merged = &incoming.providers[0];
        assert_eq!(merged.api_key.as_deref(), Some("sk-live-legacy"));
        assert_eq!(merged.keys[0].value, "sk-live-named");
        assert_eq!(merged.keys[1].value, "sk-live-backup");
        assert_eq!(
            merged
                .extra_headers
                .get("Authorization")
                .map(String::as_str),
            Some("Bearer hdr-secret")
        );
        // No stored counterpart: a sentinel header is dropped, never persisted.
        assert!(!merged.extra_headers.contains_key("x-api-key"));
        // Read-side hints and request-only flags never survive the merge.
        assert!(!merged.api_key_configured);
        assert!(!merged.clear_api_key);
        assert!(merged.keys.iter().all(|key| !key.configured));
    }

    #[test]
    fn merge_redacted_secrets_replaces_and_clears_explicit_values() {
        let current = config_with_secret_provider();

        // A genuinely new value replaces the stored one.
        let mut incoming = current.sanitize_for_web();
        {
            let provider = &mut incoming.providers[0];
            provider.api_key = Some("sk-new-legacy".to_string());
            provider.keys[0].value = "sk-new-named".to_string();
            provider
                .extra_headers
                .insert("Authorization".to_string(), "Bearer new-header".to_string());
        }
        incoming.merge_redacted_secrets(&current);
        let merged = &incoming.providers[0];
        assert_eq!(merged.api_key.as_deref(), Some("sk-new-legacy"));
        assert_eq!(merged.keys[0].value, "sk-new-named");
        // Untouched keys still keep their stored values.
        assert_eq!(merged.keys[1].value, "sk-live-backup");
        assert_eq!(
            merged
                .extra_headers
                .get("Authorization")
                .map(String::as_str),
            Some("Bearer new-header")
        );

        // Explicit clear deletes the legacy key; named keys are cleared by
        // removing their row, not by a flag.
        let mut incoming = current.sanitize_for_web();
        incoming.providers[0].api_key = None;
        incoming.providers[0].clear_api_key = true;
        incoming.merge_redacted_secrets(&current);
        assert_eq!(incoming.providers[0].api_key, None);
        assert!(!incoming.providers[0].clear_api_key);
    }

    #[test]
    fn merge_redacted_secrets_never_resurrects_deleted_secrets() {
        let current = config_with_secret_provider();

        // Deleting a named key row removes it; other rows keep their values.
        let mut incoming = current.sanitize_for_web();
        incoming.providers[0].keys.remove(1);
        incoming.providers[0].keys[0].value.clear();
        incoming.merge_redacted_secrets(&current);
        assert_eq!(incoming.providers[0].keys.len(), 1);
        assert_eq!(incoming.providers[0].keys[0].value, "sk-live-named");

        // Deleting the provider itself leaves nothing behind.
        let mut incoming = current.sanitize_for_web();
        incoming.providers.clear();
        incoming.merge_redacted_secrets(&current);
        assert!(incoming.providers.is_empty());

        // Renaming a key severs the stored-value link: the echoed sentinel is
        // cleared (validation then rejects the empty key) and never persists.
        let mut incoming = current.sanitize_for_web();
        incoming.providers[0].keys[0].id = "renamed".to_string();
        incoming.merge_redacted_secrets(&current);
        assert_eq!(incoming.providers[0].keys[0].value, "");
        assert!(
            !serde_json::to_string(&incoming)
                .expect("serialize merged config")
                .contains(REDACTED_SECRET)
        );

        // A brand-new provider that (incorrectly) echoes sentinels must not
        // persist them: there is no stored counterpart to resolve.
        let mut fresh = GatewayConfig::default();
        let mut provider = secret_provider();
        provider.id = "brand-new".to_string();
        provider.api_key = Some(REDACTED_SECRET.to_string());
        provider.keys[0].value = REDACTED_SECRET.to_string();
        provider
            .extra_headers
            .insert("X-Token".to_string(), REDACTED_SECRET.to_string());
        fresh.providers.push(provider);
        fresh.merge_redacted_secrets(&current);
        assert_eq!(fresh.providers[0].api_key, None);
        assert_eq!(fresh.providers[0].keys[0].value, "");
        assert!(!fresh.providers[0].extra_headers.contains_key("X-Token"));
    }
}
