import type { CommitPromptLocale, Locale } from "../i18n/runtime";

export type ModelType = "openai" | "anthropic";

export type MagpieProtocol = "anthropic" | "openai_chat" | "openai_responses";

export interface MagpieCatalog {
  port: number;
  models: {
    id: string;
    magpie_label?: string | null;
    display_name?: string | null;
    context_window?: number | null;
    reasoning?: boolean;
    modalities?: { input: string[] } | null;
    native_endpoints?: string[];
  }[];
  disabled: string[];
  /** Display overrides by gateway model id. */
  aliases: Record<string, string>;
  /** Wire protocol overrides by gateway model id; absent ids follow the gateway's native serving. */
  protocols: Record<string, MagpieProtocol>;
  group_name?: string | null;
  /** The channel's default image model for GenerateImage; none until one is chosen. */
  image_model?: string | null;
}

/** One customize call carries only what changed; an empty alias clears it, a null protocol clears it. */
export interface MagpieCustomize {
  group_name?: string | null;
  aliases?: Record<string, string>;
  protocols?: Record<string, MagpieProtocol | null>;
  /** The default image model; an empty string clears it. */
  image_model?: string;
}

export interface AcpCatalog {
  binary_path: string | null;
  models: Array<{
    id: string;
    name?: string | null;
    efforts: string[];
    context_window?: number | null;
    supports_images: boolean;
  }>;
  disabled: string[];
  aliases: Record<string, string>;
  group_name: string | null;
  native_agent: boolean;
}

export interface AcpCustomize {
  group_name?: string;
  aliases?: Record<string, string>;
  binary_path?: string;
  native_agent?: boolean;
}

export type VisionSettings = { mode: "cursor" } | { mode: "model"; model_id: string } | { mode: "mcp"; url: string; tool: string };

export interface SemanticSearchSettings {
  enabled: boolean;
}

export interface Model {
  supports_images: boolean;
  gateway_capabilities?: { thinking: boolean; efforts: string[] };
  model_hash: string;
  sort_order: number;
  display_name: string;
  group_name: string | null;
  type: ModelType;
  base_url: string;
  use_full_url: boolean;
  api_key: string;
  tooltip_data: string;
  model_id: string;
  reasoning_effort: string | null;
  openai_endpoint: string;
  openai_extra_params_enabled: boolean;
  openai_extra_params: Record<string, unknown>;
  custom_headers_enabled: boolean;
  anthropic_extra_params_enabled: boolean;
  anthropic_extra_params: Record<string, unknown>;
  context_window_tokens: number | null;
  max_completion_tokens: number | null;
  anthropic_max_tokens: number | null;
  anthropic_thinking_effort: string | null;
  thinking_budget_tokens: number | null;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface ModelInput {
  supports_images: boolean;
  sort_order: number;
  display_name: string;
  group_name: string | null;
  type: ModelType;
  base_url: string;
  use_full_url: boolean;
  api_key: string;
  tooltip_data: string;
  model_id: string;
  reasoning_effort: string | null;
  openai_endpoint: string;
  openai_extra_params_enabled: boolean;
  openai_extra_params: Record<string, unknown>;
  custom_headers_enabled: boolean;
  custom_headers: Record<string, string> | null;
  anthropic_extra_params_enabled: boolean;
  anthropic_extra_params: Record<string, unknown>;
  context_window_tokens: number | null;
  max_completion_tokens: number | null;
  anthropic_max_tokens: number | null;
  anthropic_thinking_effort: string | null;
  thinking_budget_tokens: number | null;
  source_model_hash?: string | null;
}

export interface ModelDiscoveryInput {
  model_hash?: string;
  type: ModelType;
  base_url: string;
  api_key: string;
  custom_headers_enabled: boolean;
  custom_headers: Record<string, string> | null;
}

export interface LegacyModelImportPreviewItem {
  model_hash: string;
  display_name: string;
  model_id: string;
  type: ModelType;
  existing: boolean;
}

export interface LegacyModelImportPreview {
  source: string;
  total: number;
  new_models: number;
  existing_models: number;
  models: LegacyModelImportPreviewItem[];
}

export interface MigrationFile {
  format: string;
  version: number;
  app_version: string;
  exported_at_ms: number;
  models: ModelInput[];
  plugin_resources: { plugin_id: string; resource_type: string; accounts: unknown[] }[];
}

export interface MigrationResult {
  models_added: number;
  models_total: number;
  resources_added: number;
  resources_updated: number;
  warnings: string[];
}

export interface LegacyModelImportResult {
  imported: number;
  skipped: number;
  total: number;
}

export interface ModelConnectivityResult {
  duration_ms: number;
  first_valid_response_ms: number | null;
  output_tokens: number;
  tokens_per_second: number;
  tokens_estimated: boolean;
  output: string;
}

export type CaState = "missing" | "untrusted" | "ready" | "invalid";
export type IntegrationState = "disabled" | "enabled" | "degraded";
export interface CursorHarnessStatus {
  platform: string;
  ca: CaState;
  configured_models: number;
  enabled_models: number;
  integration: IntegrationState;
  settings_applied: boolean;
  proxy_url: string | null;
  ca_install_command: string | null;
}

export type WorkspaceExtensionState = "missing" | "outdated" | "current";
export interface WorkspaceExtensionStatus {
  state: WorkspaceExtensionState;
  installed_version: string | null;
  expected_version: string;
  cursor_cli: boolean;
}

export interface PortSettings {
  proxy_port: number;
  service_port: number;
  inference_port: number;
}

export interface ExternalApiSettings {
  enabled: boolean;
  api_key: string;
}

export type ExternalApiView = ExternalApiSettings & { base_url: string | null };

export interface PublicGatewayModel {
  public_id: string;
  internal_id: string;
  display_name: string;
  group_name: string;
  is_plugin: boolean;
  plugin_id: string | null;
  supports_images: boolean;
  context_window_tokens: number | null;
  max_output_tokens: number | null;
}

export interface ZedHarnessStatus {
  enabled: boolean;
  settings_applied: boolean;
  default_model: string;
  effort: string;
  gateway_url: string | null;
  api_key: string;
  zed_installed: boolean;
  zed_binary_path: string | null;
  zed_settings_path: string;
  delta_installed: boolean;
  delta_binary_path: string | null;
  models: PublicGatewayModel[];
}

export interface UpdateZedHarnessInput {
  enabled: boolean;
  default_model?: string;
  effort?: string;
}

export interface StatisticsStorage {
  data_dir: string | null;
  call_count: number;
  detailed_call_count: number;
  trace_count: number;
  conversation_count: number;
  database_bytes: number;
  free_bytes: number;
  detail_bytes: number;
  conversation_bytes: number;
  summary_bytes: number;
  cache_bytes: number;
  log_bytes: number;
  plugin_bytes: number;
}

export type StatisticsStorageScope = "details" | "cache" | "all";

export interface ClearStorageResult {
  storage: StatisticsStorage;
  reclaimed_bytes: number;
}

export type ProxyMode = "default" | "custom";

export interface ProxySettings {
  mode: ProxyMode;
  address: string;
  auth_enabled: boolean;
  username: string;
  has_password: boolean;
}

export interface ProxySettingsInput {
  mode: ProxyMode;
  address: string;
  auth_enabled: boolean;
  username: string;
  password?: string;
}

export type TabMode = "public" | "direct" | "custom";

export interface TabSettings {
  mode: TabMode;
  address: string;
}

export interface DesktopSettings {
  silent_start: boolean;
  show_dock_icon: boolean;
  /** The interface language the app reports; prompts the server writes into Cursor follow it. */
  language?: string;
}

export interface CommitSettings {
  model_id: string;
  prompt: string;
  prompt_locale: CommitPromptLocale;
}

export interface CommitSettingsView extends CommitSettings {
  default_prompt: string;
}

export interface WebTunnelStatus {
  phase: "unbound" | "disabled" | "connecting" | "connected" | "retrying" | "rejected" | "failed";
  attempt: number;
  retry_at_ms: number | null;
  reachability: {
    status: "checking" | "reachable" | "unreachable";
    cause: "not_linked" | "connector_not_running" | "connector_not_ready" | "dns_failed" | "timeout" |
      "edge_unreachable" | "origin_unreachable" | "unexpected_response" | "unauthorized" | null;
    checked_at_ms: number | null;
  };
  server_url: string;
  email: string;
  machine_id: string;
  bound: boolean;
  connected: boolean;
  url: string | null;
  public_url: string;
}

export interface WebTunnelLoginResponse {
  requires_2fa: boolean;
  temp_token?: string;
  user_email_masked?: string;
  status: RemoteStatus;
}

export interface RemoteHostRequest {
  request_id: string;
  code: string;
  server_url: string;
  email: string;
  status: "pending" | "approved" | "linked" | "denied" | "cancelled" | "expired" | "failed";
  expires_at_ms: number;
}

export interface RemoteHostRequestResponse {
  request: RemoteHostRequest | null;
}

export type RemoteAgentId = "claude_code" | "codex" | "antigravity";

export interface RemoteAgentAvailability {
  id: RemoteAgentId;
  available: boolean;
}

export interface RemoteStatus {
  lan_url?: string | null;
  enabled: boolean;
  web_tunnel: WebTunnelStatus;
  cursor: boolean;
  agents: RemoteAgentAvailability[];
  devices: { id: string; name: string; paired_at_ms: number; online: boolean }[];
  pairing: PendingPairing | null;
  approvals: (PendingPairing & { name: string; code: string })[];
  error: string | null;
}

export interface PendingPairing {
  id: string;
  expires_at_ms: number;
}

export interface PairingLink extends PendingPairing {
  web: { link: string; svg: string };
}

export interface RemoteEnvironments {
  supported: boolean;
  environments: { id: string; name: string; online: boolean; url: string; activity: RemoteActivity }[];
}

export interface RemoteActivity {
  running: number;
  waiting_for_approval: number;
  waiting_for_input: number;
  completed: number;
  failed: number;
}

export type AgentId = "claude_code" | "codex" | "antigravity";
export type AgentMode = "direct" | "gateway";

export interface ClaudeModelSlot {
  display_name: string;
  model_id: string;
  support_1m: boolean;
}

export interface ClaudeSlots {
  sonnet: ClaudeModelSlot;
  opus: ClaudeModelSlot;
  fable: ClaudeModelSlot;
  haiku: ClaudeModelSlot;
  subagent: ClaudeModelSlot;
}

export interface ClaudeFlags {
  hide_attribution: boolean;
  enable_tool_search: boolean;
  disable_autoupdater: boolean;
  disable_artifact: boolean;
  disable_auto_mode_server: boolean;
}

export interface AgentProvider {
  id: string;
  name: string;
  is_official: boolean;
  plugin_id: string;
  base_url: string;
  api_key: string;
  auth_field: string;
  model_id: string;
  claude_slots: ClaudeSlots;
  claude_flags: ClaudeFlags;
  reasoning_effort: string;
  codex_1m: boolean;
  codex_compact_limit: number | null;
  wire_protocol: string;
  notes: string;
  raw_config: string;
}

export interface UpsertAgentProviderInput {
  id: string;
  name: string;
  plugin_id?: string;
  base_url: string;
  api_key: string;
  auth_field: string;
  model_id: string;
  claude_slots: ClaudeSlots;
  claude_flags: ClaudeFlags;
  reasoning_effort: string;
  codex_1m: boolean;
  codex_compact_limit: number | null;
  wire_protocol: string;
  notes: string;
  raw_config: string;
}

export interface AntigravitySnapshot {
  installed: boolean;
  config_path: string;
  config_json: string;
  default_model: string;
}

export interface AgentStatus {
  id: AgentId;
  installed: boolean;
  config_path: string | null;
  live_model: string | null;
  live_base_url: string | null;
}

export type CliToolId = "cursor" | "zed" | "delta" | "claude_code" | "codex" | "antigravity";

export interface CliToolStatus {
  id: CliToolId;
  installed: boolean;
  binary_path: string | null;
  installed_version: string | null;
  latest_version: string | null;
  update_available: boolean;
  can_update: boolean;
  install_hint: string | null;
  download_url: string | null;
  error: string | null;
}

export interface CliToolUpdateResult {
  status: CliToolStatus;
  output: string;
}

export interface AgentToolSnapshot {
  status: AgentStatus;
  providers: AgentProvider[];
  active_id: string;
  mode: AgentMode;
  gateway_url: string | null;
}

export interface QuotaWindow {
  label: string;
  used_percent: number;
  remaining_percent: number;
  reset_at: string | null;
}

export interface ProviderQuota {
  provider_id: string;
  status: "ok" | "not_logged_in" | "unsupported" | "error";
  plan_label: string | null;
  balance: number | null;
  limit: number | null;
  unit: string | null;
  windows: QuotaWindow[];
  message: string | null;
}

export interface ModelPrice {
  input_per_million: number;
  output_per_million: number;
  cache_read_per_million: number | null;
  cache_write_per_million: number | null;
  currency: "USD" | "CNY";
  updated_at_ms: number;
}

export interface ModelPriceEntry {
  provider_url: string;
  model_id: string;
  channel_name: string;
  last_call_ms: number | null;
  price: ModelPrice | null;
}

export interface ModelPriceInput {
  provider_url: string;
  model_id: string;
  input_per_million: number;
  output_per_million: number;
  cache_read_per_million?: number | null;
  cache_write_per_million?: number | null;
  currency: "USD" | "CNY";
}

export type PluginRuntimeState = "uninitialized" | "initializing" | "ready" | "failed" | "unsupported";
export type PluginRuntimePhase = "checking" | "downloading" | "verifying" | "installing" | "validating";

export interface PluginRuntimeStatus {
  state: PluginRuntimeState;
  version: string;
  target: string | null;
  phase: PluginRuntimePhase | null;
  downloaded_bytes: number;
  total_bytes: number | null;
  error: string | null;
}

/** 插件提供的显示文本:纯字符串或 locale → 文本映射。 */
export type PluginLocalizedText = string | Record<string, string>;

export function pluginText(value: PluginLocalizedText | null | undefined, locale: string): string {
  if (!value) return "";
  if (typeof value === "string") return value;
  if (value[locale]) return value[locale];
  const language = locale.split("-")[0].toLowerCase();
  for (const [key, text] of Object.entries(value)) {
    const normalized = key.toLowerCase();
    if (normalized === language || normalized.startsWith(`${language}-`)) return text;
  }
  return value["en-US"] ?? value["en"] ?? Object.values(value)[0] ?? "";
}

export interface PluginResourceState {
  status: "ready" | "cooling" | "invalid";
  retryAtMs?: number | null;
  message?: string | null;
}

export interface PluginResourceMetric {
  id: string;
  label: PluginLocalizedText;
  unit: "percent" | "count";
  value: number;
  resetAtMs?: number | null;
}

export interface PluginResourceView {
  id: string;
  state: PluginResourceState;
  displayName: string;
  description: PluginLocalizedText | null;
  metrics: PluginResourceMetric[];
  createdAtMs: number;
}

export interface PluginAddMethod {
  type: "oauth2.0" | "oauth2.authorization-code";
  id: string;
  displayName: PluginLocalizedText;
  description: PluginLocalizedText | null;
  callback?: { port: number | null; path: string | null };
}

export interface PluginImportDescriptor {
  displayName: PluginLocalizedText;
  description: PluginLocalizedText | null;
  accept: string[];
  multiple: boolean;
}

export interface PluginResourceAction {
  id: string;
  displayName: PluginLocalizedText;
  description: PluginLocalizedText | null;
  target: "resource" | "card";
  destructive: boolean;
}

export interface PluginResourceActionField {
  id: string;
  label: PluginLocalizedText;
  value: string;
}

export interface PluginResourceActionCard {
  id: string;
  title: PluginLocalizedText;
  status: PluginLocalizedText | null;
  grantedAtMs: number | null;
  expiresAtMs: number | null;
  fields: PluginResourceActionField[];
}

export interface PluginResourceActionResult {
  title: PluginLocalizedText;
  description: PluginLocalizedText | null;
  cards: PluginResourceActionCard[];
}

export interface PluginResourceDescriptor {
  type: string;
  displayName: PluginLocalizedText;
  add: PluginAddMethod[];
  import: PluginImportDescriptor | null;
  canRefresh: boolean;
  canRemove: boolean;
  actions: PluginResourceAction[];
  resources: PluginResourceView[];
}

export interface PluginModelDescriptor {
  id: string;
  pluginId: string;
  pluginName: string;
  providerId: string;
  modelId: string;
  displayName: string;
  description: string | null;
  icon: string;
  providerType: string;
  maxOutputTokens: number | null;
  images: boolean;
  enabled: boolean;
}

export interface PluginProviderDescriptor {
  id: string;
  pluginId: string;
  displayName: PluginLocalizedText;
  description: PluginLocalizedText | null;
  providerType: string;
  resourceType: string | null;
  hasModels: boolean;
  configured: boolean;
  models: PluginModelDescriptor[];
}

export interface PluginDescriptor {
  id: string;
  name: string;
  version: string;
  author: string | null;
  icon: string;
  providers: PluginProviderDescriptor[];
  resources: PluginResourceDescriptor[];
}

export interface PluginOAuthBegin {
  sessionId: string;
  userCode: string | null;
  verificationUrl: string;
  verificationUrlComplete: string | null;
  expiresAtMs: number;
  pollIntervalMs: number;
}

export type PluginOAuthPoll =
  | { status: "pending"; pollIntervalMs: number }
  | { status: "completed"; added: number; updated: number; modelSyncError: string | null }
  | { status: "denied"; message: string | null }
  | { status: "failed"; message: string };

export interface PluginImportFile {
  name: string;
  content: string;
}

export interface PluginImportResult {
  added: number;
  updated: number;
  warnings: string[];
  modelSyncError: string | null;
}

export function configuredPluginModels(plugins: PluginDescriptor[]): PluginModelDescriptor[] {
  return plugins.flatMap((plugin) =>
    plugin.providers.flatMap((provider) => provider.configured ? provider.models.filter((model) => model.enabled) : []));
}

export interface OverviewMetrics {
  llm_calls: number;
  successful_calls: number;
  failed_calls: number;
  token_usage: number;
  prompt_tokens: number;
  input_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  output_tokens: number;
  costs: CurrencyCost[];
  unpriced_calls: number;
  avg_ttft_ms: number | null;
  output_tokens_per_second: number | null;
}

export interface CurrencyCost {
  currency: string;
  amount: number;
}

export type OverviewGranularity = "minute" | "hour" | "day";

export interface OverviewBucket {
  bucket_start_ms: number;
  input_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  output_tokens: number;
  calls: number;
  failed_calls: number;
  avg_ttft_ms: number | null;
  output_tokens_per_second: number | null;
  costs: CurrencyCost[];
}

export interface Overview {
  metrics: OverviewMetrics;
  granularity: OverviewGranularity;
  series: OverviewBucket[];
}

export interface LlmCall {
  call_kind: "provider_llm" | "cursor_official";
  route: "local_byok" | "cursor_official";
  call_id: string;
  run_id: string;
  conversation_id: string;
  provider_call_index: number;
  model_hash: string | null;
  provider_type: string;
  provider_url: string;
  request_type: string;
  request_url: string;
  model_id: string;
  display_name: string;
  reasoning_effort: string | null;
  fast: boolean | null;
  status: string;
  finish_reason: string | null;
  created_at_ms: number;
  ttfb_ms: number | null;
  ttft_ms: number | null;
  ttfr_ms: number | null;
  duration_ms: number | null;
  input_tokens: number | null;
  output_tokens: number | null;
  total_tokens: number | null;
  cache_read_tokens: number | null;
  cache_write_tokens: number | null;
  reasoning_tokens: number | null;
  usage?: { context_input_tokens?: number | null } | null;
  message_count: number;
  tool_count: number;
  launched_tool_count: number | null;
  run_kind: string | null;
  subagent_kind: string | null;
  http_status: number | null;
  error_kind: string | null;
  error_message: string | null;
  detailed: boolean;
}

export interface CallDetail {
  call: LlmCall;
  request: { headers: unknown; body: unknown; byte_count: number } | null;
  response_chunks: Array<{ seq: number; received_offset_ms: number; data: string; byte_count: number }>;
  cursor_trace: {
    trace: {
      request_id: string;
      conversation_id: string | null;
      route: "local_byok" | "cursor_official";
      model_id: string | null;
      status: string;
      request_bytes: number;
      response_bytes: number;
      response_event_count: number;
      http_status: number | null;
      received_at_ms: number;
      first_response_at_ms: number | null;
      finished_at_ms: number | null;
      error_message: string | null;
    };
    artifacts: Array<{
      seq: number;
      artifact_type: string;
      source: string;
      metadata: unknown;
      created_at_ms: number;
      byte_count: number;
      encoding: "utf8" | "base64";
      data: string;
    }>;
  } | null;
}

export interface CallPageQuery {
  limit?: number;
  offset?: number;
  status?: string;
  model?: string;
  error_kind?: string;
  q?: string;
  from_ms?: number;
  to_ms?: number;
}

export type RetentionPolicy = "90_days" | "180_days" | "unlimited" | "custom";

export interface RetentionSettings {
  policy: RetentionPolicy;
  custom_days: number;
}

export interface StorageCompaction {
  before_bytes: number;
  after_bytes: number;
  reclaimed_bytes: number;
}

export interface LocalRunSettingsView {
  auto_allow_ssh_hosts: string[];
  known_ssh_hosts: string[];
}

export type AgentWindowMode = "molten" | "glass";

export interface AgentWindowSettingsView {
  mode: AgentWindowMode;
  ssh_remote_proxy_port: number;
  local_proxy_port: number | null;
  ca_ready: boolean;
  configured_ssh_hosts: string[];
  known_ssh_hosts: string[];
  manual_setup_snippet: string | null;
}

export interface AgentWindowSshActionResult {
  settings: AgentWindowSettingsView;
  remote_applied: boolean;
  manual_snippet: string | null;
}

export interface MinimalModeSettings {
  enabled: boolean;
}

export interface CacheWarmupSettings {
  enabled: boolean;
}

const packagedDesktop = "__TAURI_INTERNALS__" in window
  || window.location.protocol === "tauri:"
  || window.location.hostname === "tauri.localhost";
const API_ROOT = "/__byok-api__/api";

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  let response: Response;
  try {
    response = await fetch(`${API_ROOT}${path}`, {
      ...init,
      headers: init?.body ? { "content-type": "application/json", ...init.headers } : init?.headers,
    });
  } catch (cause) {
    throw new Error(t("无法连接本地管理服务"), { cause });
  }
  if (!response.ok) {
    const body = await response.text();
    let message = body;
    try {
      const parsed = JSON.parse(body) as { message?: unknown };
      if (typeof parsed.message === "string") message = parsed.message;
    } catch {
      // Plain-text errors are already suitable for display.
    }
    throw new Error(message || `${response.status} ${response.statusText}`);
  }
  if (response.status === 204) return undefined as T;
  return response.json() as Promise<T>;
}

export const api = {
  magpie: () => request<MagpieCatalog | null>("/providers/magpie"),
  connectMagpie: () => request<void>("/providers/magpie", {method: "POST"}),
  disconnectMagpie: () => request<void>("/providers/magpie", {method: "DELETE"}),
  selectMagpieModels: (ids: string[]) => request<void>("/providers/magpie/selection", {method: "PUT", body: JSON.stringify(ids)}),
  customizeMagpie: (input: MagpieCustomize) => request<MagpieCatalog | null>("/providers/magpie/customize", {method: "PUT", body: JSON.stringify(input)}),
  acp: () => request<AcpCatalog | null>("/providers/acp"),
  connectAcp: (binaryPath?: string) => request<void>("/providers/acp", {method: "POST", body: JSON.stringify({binary_path: binaryPath || undefined})}),
  disconnectAcp: () => request<void>("/providers/acp", {method: "DELETE"}),
  selectAcpModels: (ids: string[]) => request<void>("/providers/acp/selection", {method: "PUT", body: JSON.stringify(ids)}),
  customizeAcp: (input: AcpCustomize) => request<AcpCatalog | null>("/providers/acp/customize", {method: "PUT", body: JSON.stringify(input)}),
  models: () => request<Model[]>("/models"),
  createModels: (models: ModelInput[]) => request<Model[]>("/models", { method: "POST", body: JSON.stringify({ models }) }),
  reorderModels: (modelHashes: string[]) => request<Model[]>("/models/order", { method: "PUT", body: JSON.stringify({ model_hashes: modelHashes }) }),
  discoverModels: (input: ModelDiscoveryInput) => request<{ models: string[] }>("/models/discover", { method: "POST", body: JSON.stringify(input) }),
  previewV0049Models: () => request<LegacyModelImportPreview>("/models/import-v0049"),
  importV0049Models: () => request<LegacyModelImportResult>("/models/import-v0049", { method: "POST" }),
  updateModel: (hash: string, model: ModelInput) => request<Model>(`/models/${hash}`, { method: "PUT", body: JSON.stringify(model) }),
  deleteModel: (hash: string) => request<void>(`/models/${hash}`, { method: "DELETE" }),
  migrationExportUrl: () => `${API_ROOT}/migration/export`,
  migrationImport: (file: MigrationFile) => request<MigrationResult>("/migration/import", { method: "POST", body: JSON.stringify(file) }),
  testModel: (hash: string, testId: string, signal?: AbortSignal) => request<ModelConnectivityResult>(`/models/${encodeURIComponent(hash)}/test/${encodeURIComponent(testId)}`, { method: "POST", signal }),
  cancelModelTest: (hash: string, testId: string) => request<void>(`/models/${encodeURIComponent(hash)}/test/${encodeURIComponent(testId)}`, { method: "DELETE" }),
  overview: (filter?: { startMs: number; endMs: number; modelHashes?: string[]; bucketMs?: number }) => {
    const params = new URLSearchParams();
    if (filter) {
      params.set("start_ms", String(filter.startMs));
      params.set("end_ms", String(filter.endMs));
      if (filter.modelHashes?.length) params.set("model_hashes", JSON.stringify(filter.modelHashes));
      if (filter.bucketMs) params.set("bucket_ms", String(filter.bucketMs));
    }
    const query = params.toString();
    return request<Overview>(`/overview${query ? `?${query}` : ""}`);
  },
  cursorHarness: () => request<CursorHarnessStatus>("/harness/cursor/status"),
  initializeCursorCa: () => request<CursorHarnessStatus>("/harness/cursor/ca/initialize", { method: "POST" }),
  plugins: () => request<PluginDescriptor[]>("/plugins"),
  pluginOAuthBegin: (pluginId: string, resourceType: string, methodId: string) => request<PluginOAuthBegin>(`/plugins/${encodeURIComponent(pluginId)}/resources/${encodeURIComponent(resourceType)}/add/${encodeURIComponent(methodId)}/begin`, { method: "POST" }),
  pluginOAuthPoll: (sessionId: string, signal?: AbortSignal) => request<PluginOAuthPoll>(`/plugins/oauth/${encodeURIComponent(sessionId)}/poll`, { method: "POST", signal }),
  importPluginResources: (pluginId: string, resourceType: string, files: PluginImportFile[]) => request<PluginImportResult>(`/plugins/${encodeURIComponent(pluginId)}/resources/${encodeURIComponent(resourceType)}/import`, { method: "POST", body: JSON.stringify(files) }),
  refreshPluginResource: (pluginId: string, resourceType: string, resourceId: string) => request<void>(`/plugins/${encodeURIComponent(pluginId)}/resources/${encodeURIComponent(resourceType)}/${encodeURIComponent(resourceId)}/refresh`, { method: "POST" }),
  pluginResourceAction: (pluginId: string, resourceType: string, resourceId: string, actionId: string, input: unknown = {}) => request<PluginResourceActionResult>(`/plugins/${encodeURIComponent(pluginId)}/resources/${encodeURIComponent(resourceType)}/${encodeURIComponent(resourceId)}/actions/${encodeURIComponent(actionId)}`, { method: "POST", body: JSON.stringify(input) }),
  deletePluginResource: (pluginId: string, resourceType: string, resourceId: string) => request<void>(`/plugins/${encodeURIComponent(pluginId)}/resources/${encodeURIComponent(resourceType)}/${encodeURIComponent(resourceId)}`, { method: "DELETE" }),
  syncPluginModels: (pluginId: string, providerId: string) => request<{ models: number }>(`/plugins/${encodeURIComponent(pluginId)}/providers/${encodeURIComponent(providerId)}/models/sync`, { method: "POST" }),
  setPluginModelEnabled: (pluginId: string, providerId: string, modelId: string, enabled: boolean) => request<void>(`/plugins/${encodeURIComponent(pluginId)}/providers/${encodeURIComponent(providerId)}/models/enabled`, { method: "PUT", body: JSON.stringify({ modelId, enabled }) }),
  pluginResourceExportUrl: (servicePort: number, pluginId: string, resourceType: string) => `http://127.0.0.1:${servicePort}${API_ROOT}/plugins/${encodeURIComponent(pluginId)}/resources/${encodeURIComponent(resourceType)}/export`,
  removePluginConfiguration: (pluginId: string) => request<void>(`/plugins/${encodeURIComponent(pluginId)}`, { method: "DELETE" }),
  pluginRuntime: () => request<PluginRuntimeStatus>("/plugins/runtime"),
  initializePluginRuntime: () => request<PluginRuntimeStatus>("/plugins/runtime", { method: "POST" }),
  cancelPluginRuntimeInitialization: () => request<PluginRuntimeStatus>("/plugins/runtime", { method: "DELETE" }),
  openCursorCaInstallTerminal: async (command: string) => {
    if (!packagedDesktop) throw new Error(t("请在桌面应用中打开终端安装 CA"));
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("open_terminal_with_command", { command });
  },
  copyCursorText: async (text: string) => {
    if (!packagedDesktop) throw new Error(t("请在桌面应用中复制到系统剪贴板"));
    const { writeText } = await import("@tauri-apps/plugin-clipboard-manager");
    await writeText(text);
  },
  setCursorEnabled: (enabled: boolean) => request<CursorHarnessStatus>("/harness/cursor/enabled", { method: "PUT", body: JSON.stringify({ enabled }) }),
  zedHarness: () => request<ZedHarnessStatus>("/harness/zed/status"),
  updateZedHarness: (input: UpdateZedHarnessInput) => request<ZedHarnessStatus>("/harness/zed", { method: "PUT", body: JSON.stringify(input) }),
  workspaceExtensionStatus: () => request<WorkspaceExtensionStatus>("/harness/cursor/workspace-extension/status"),
  installWorkspaceExtension: () => request<WorkspaceExtensionStatus>("/harness/cursor/workspace-extension/install", { method: "POST" }),
  saveWorkspaceExtensionVsix: () => request<{ saved_to: string }>("/harness/cursor/workspace-extension/vsix", { method: "POST" }),
  agentTool: (id: AgentId) => request<AgentToolSnapshot>(`/agents/${encodeURIComponent(id)}`),
  agentQuotas: (id: AgentId, providerId?: string) =>
    request<ProviderQuota[]>(
      `/agents/${encodeURIComponent(id)}/quotas${providerId ? `?provider_id=${encodeURIComponent(providerId)}` : ""}`,
    ),
  upsertAgentProvider: (id: AgentId, input: UpsertAgentProviderInput) =>
    request<AgentToolSnapshot>(`/agents/${encodeURIComponent(id)}/providers`, { method: "POST", body: JSON.stringify(input) }),
  deleteAgentProvider: (id: AgentId, providerId: string) =>
    request<AgentToolSnapshot>(`/agents/${encodeURIComponent(id)}/providers/${encodeURIComponent(providerId)}`, { method: "DELETE" }),
  switchAgentProvider: (id: AgentId, input: { provider_id: string; mode: AgentMode }) =>
    request<AgentToolSnapshot>(`/agents/${encodeURIComponent(id)}/switch`, { method: "POST", body: JSON.stringify(input) }),
  antigravityConfig: () => request<AntigravitySnapshot>("/agents/antigravity/config"),
  saveAntigravityConfig: (input: { config_json: string; default_model: string }) =>
    request<AntigravitySnapshot>("/agents/antigravity/config", { method: "PUT", body: JSON.stringify(input) }),
  cliToolStatus: (id: CliToolId, checkLatest = true) =>
    request<CliToolStatus>(`/agents/${encodeURIComponent(id)}/cli-status?check_latest=${checkLatest ? "true" : "false"}`),
  updateCliTool: (id: CliToolId) =>
    request<CliToolUpdateResult>(`/agents/${encodeURIComponent(id)}/cli-update`, { method: "POST" }),
  calls: (query?: CallPageQuery) => {
    const params = new URLSearchParams();
    params.set("limit", String(query?.limit ?? 500));
    if (query?.offset) params.set("offset", String(query.offset));
    if (query?.status && query.status !== "all") params.set("status", query.status);
    if (query?.model) params.set("model", query.model);
    if (query?.error_kind) params.set("error_kind", query.error_kind);
    if (query?.q) params.set("q", query.q);
    if (query?.from_ms !== undefined) params.set("from_ms", String(query.from_ms));
    if (query?.to_ms !== undefined) params.set("to_ms", String(query.to_ms));
    return request<LlmCall[]>(`/llm-calls?${params.toString()}`);
  },
  callDiagnosticUrl: (id: string) => `${API_ROOT}/llm-calls/${encodeURIComponent(id)}/diagnostic`,
  remote: () => request<RemoteStatus>("/remote"),
  setRemote: (enabled: boolean) => request<RemoteStatus>("/remote", { method: "PUT", body: JSON.stringify({ enabled }) }),
  loginRemoteWebTunnel: (input: { server_url: string; email: string; password: string }) =>
    request<WebTunnelLoginResponse>("/remote/web-tunnel/login", { method: "POST", body: JSON.stringify(input) }),
  loginRemoteWebTunnel2fa: (input: { server_url: string; temp_token: string; totp_code: string }) =>
    request<WebTunnelLoginResponse>("/remote/web-tunnel/login-2fa", { method: "POST", body: JSON.stringify(input) }),
  logoutRemoteWebTunnel: () => request<RemoteStatus>("/remote/web-tunnel", { method: "DELETE" }),
  retryRemoteWebTunnel: () => request<RemoteStatus>("/remote/web-tunnel/retry", { method: "POST" }),
  remoteHostRequest: () => request<RemoteHostRequestResponse>("/remote/web-tunnel/host-request"),
  createRemoteHostRequest: ({ server_url, email }: Pick<RemoteHostRequest, "server_url" | "email">) =>
    request<RemoteHostRequestResponse>("/remote/web-tunnel/host-request", { method: "POST", body: JSON.stringify({ server_url, email }) }),
  cancelRemoteHostRequest: (requestId: string) =>
    request<RemoteHostRequestResponse>(`/remote/web-tunnel/host-request?request_id=${encodeURIComponent(requestId)}`, { method: "DELETE" }),
  checkRemoteReachability: () => request<RemoteStatus>("/remote/web-tunnel/reachability", { method: "POST" }),
  remoteEnvironments: () => request<RemoteEnvironments>("/remote/environments"),
  pairLan: () => request<PairingLink>("/remote/lan", { method: "POST" }),
  pairRemote: () => request<PairingLink>("/remote/pairing", { method: "POST" }),
  revokeRemotePairing: (id: string) => request<RemoteStatus>(`/remote/pairing/${encodeURIComponent(id)}`, { method: "DELETE" }),
  decideRemoteApproval: (id: string, allow: boolean) =>
    request<RemoteStatus>(`/remote/approvals/${encodeURIComponent(id)}`, { method: "POST", body: JSON.stringify({ allow }) }),
  removeRemoteDevice: (id: string) => request<void>(`/remote/devices/${encodeURIComponent(id)}`, { method: "DELETE" }),
  browserDevTools: () => request<{ connected: boolean }>("/browser-devtools"),
  call: (id: string) => request<CallDetail>(`/llm-calls/${encodeURIComponent(id)}`),
  openCallDetails: async (id: string) => {
    const url = new URL(window.location.href);
    url.hash = `/calls/${encodeURIComponent(id)}`;
    await request<void>("/desktop/open-external-url", { method: "POST", body: JSON.stringify({ url: url.toString() }) });
  },
  openExternalUrl: (url: string) => request<void>("/desktop/open-external-url", { method: "POST", body: JSON.stringify({ url }) }),
  openDataDirectory: () => request<void>("/desktop/open-data-dir", { method: "POST" }),
  observability: () => request<{ detailed: boolean }>("/settings/observability"),
  setObservability: (detailed: boolean) => request<{ detailed: boolean }>("/settings/observability", { method: "PUT", body: JSON.stringify({ detailed }) }),
  ports: () => request<PortSettings>("/settings/ports"),
  setPorts: (settings: PortSettings) => request<PortSettings>("/settings/ports", { method: "PUT", body: JSON.stringify(settings) }),
  externalApiSettings: () => request<ExternalApiView>("/settings/external-api"),
  setExternalApiSettings: (settings: ExternalApiSettings) => request<ExternalApiView>("/settings/external-api", { method: "PUT", body: JSON.stringify(settings) }),
  statisticsStorage: () => request<StatisticsStorage>("/settings/storage/statistics"),
  clearStatisticsStorage: (scope: StatisticsStorageScope) => request<ClearStorageResult>("/settings/storage/statistics", { method: "DELETE", body: JSON.stringify({ scope }) }),
  compactStorage: () => request<StorageCompaction>("/settings/storage/compact", { method: "POST" }),
  retentionSettings: () => request<RetentionSettings>("/settings/storage/retention"),
  setRetentionSettings: (settings: RetentionSettings) => request<RetentionSettings>("/settings/storage/retention", { method: "PUT", body: JSON.stringify(settings) }),
  minimalModeSettings: () => request<MinimalModeSettings>("/settings/minimal-mode"),
  setMinimalModeSettings: (settings: MinimalModeSettings) => request<MinimalModeSettings>("/settings/minimal-mode", { method: "PUT", body: JSON.stringify(settings) }),
  cacheWarmupSettings: () => request<CacheWarmupSettings>("/settings/cache-warmup"),
  setCacheWarmupSettings: (settings: CacheWarmupSettings) => request<CacheWarmupSettings>("/settings/cache-warmup", { method: "PUT", body: JSON.stringify(settings) }),
  localRunSettings: () => request<LocalRunSettingsView>("/settings/local-run"),
  setLocalRunSettings: (settings: { auto_allow_ssh_hosts: string[] }) => request<LocalRunSettingsView>("/settings/local-run", { method: "PUT", body: JSON.stringify(settings) }),
  agentWindowSettings: () => request<AgentWindowSettingsView>("/settings/agent-window"),
  setAgentWindowSettings: (settings: { mode: AgentWindowMode; ssh_remote_proxy_port: number }) =>
    request<AgentWindowSettingsView>("/settings/agent-window", { method: "PUT", body: JSON.stringify(settings) }),
  setupAgentWindowSsh: (input: { host: string; local_only?: boolean }) =>
    request<AgentWindowSshActionResult>("/settings/agent-window/ssh/setup", { method: "POST", body: JSON.stringify(input) }),
  removeAgentWindowSsh: (input: { host: string }) =>
    request<AgentWindowSshActionResult>("/settings/agent-window/ssh/setup", { method: "DELETE", body: JSON.stringify(input) }),
  proxySettings: () => request<ProxySettings>("/settings/proxy"),
  setProxySettings: (settings: ProxySettingsInput) => request<ProxySettings>("/settings/proxy", { method: "PUT", body: JSON.stringify(settings) }),
  tabSettings: () => request<TabSettings>("/settings/tab"),
  setTabSettings: (settings: TabSettings) => request<TabSettings>("/settings/tab", { method: "PUT", body: JSON.stringify(settings) }),
  desktopSettings: () => request<DesktopSettings>("/settings/desktop"),
  setDesktopSettings: (settings: DesktopSettings) => request<DesktopSettings>("/settings/desktop", { method: "PUT", body: JSON.stringify(settings) }),
  setDesktopLanguage: (language: string) => request<DesktopSettings>("/settings/desktop/language", { method: "PUT", body: JSON.stringify({ language }) }),
  visionSettings: () => request<VisionSettings>("/settings/vision"),
  setVisionSettings: (settings: VisionSettings) => request<VisionSettings>("/settings/vision", { method: "PUT", body: JSON.stringify(settings) }),
  semanticSearchSettings: () => request<SemanticSearchSettings>("/settings/semantic-search"),
  setSemanticSearchSettings: (settings: SemanticSearchSettings) => request<SemanticSearchSettings>("/settings/semantic-search", { method: "PUT", body: JSON.stringify(settings) }),
  commitSettings: (locale: Locale) => request<CommitSettingsView>("/settings/commit", { headers: { "accept-language": locale } }),
  setCommitSettings: (settings: CommitSettings) => request<CommitSettingsView>("/settings/commit", { method: "PUT", body: JSON.stringify(settings) }),
  modelPrices: () => request<ModelPriceEntry[]>("/model-prices"),
  setModelPrice: (input: ModelPriceInput) => request<ModelPrice>("/model-prices", { method: "PUT", body: JSON.stringify(input) }),
  deleteModelPrice: (key: { provider_url: string; model_id: string }) => request<void>("/model-prices", { method: "DELETE", body: JSON.stringify(key) }),
};
