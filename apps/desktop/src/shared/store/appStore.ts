import { useSyncExternalStore } from "react";
import { api, type CursorHarnessStatus, type LlmCall, type Model, type ModelInput, type ModelPriceEntry, type Overview, type PluginDescriptor, type PluginRuntimeStatus, type PortSettings, type UpdateZedHarnessInput, type WorkspaceExtensionStatus, type ZedHarnessStatus } from "../api";
import { applyTheme, isThemeId, type ThemeId } from "../theme/theme";

export type AppSnapshot = {
  models: Model[];
  calls: LlmCall[];
  overview: Overview;
  detailed: boolean;
  ports: PortSettings;
  modelPrices: ModelPriceEntry[];
  busy: boolean;
  error: string | null;
  theme: ThemeId;
  cursorHarness: CursorHarnessStatus | null;
  cursorBusy: boolean;
  zedHarness: ZedHarnessStatus | null;
  zedBusy: boolean;
  workspaceExtension: WorkspaceExtensionStatus | null;
  workspaceExtensionBusy: boolean;
  workspaceExtensionError: string | null;
  pluginRuntime: PluginRuntimeStatus | null;
  plugins: PluginDescriptor[];
};

const savedTheme = (): ThemeId => {
  try {
    const saved = localStorage.getItem("cursor-byok.theme");
    return isThemeId(saved) ? saved : "default-light";
  } catch {
    return "default-light";
  }
};

let snapshot: AppSnapshot = {
  models: [],
  calls: [],
  overview: {
    metrics: {
      llm_calls: 0,
      successful_calls: 0,
      failed_calls: 0,
      token_usage: 0,
      prompt_tokens: 0,
      input_tokens: 0,
      cache_read_tokens: 0,
      cache_write_tokens: 0,
      output_tokens: 0,
      costs: [],
      unpriced_calls: 0,
      avg_ttft_ms: null,
      output_tokens_per_second: null,
    },
    granularity: "day",
    series: [],
  },
  detailed: false,
  ports: { proxy_port: 0, service_port: 0, inference_port: 0 },
  modelPrices: [],
  busy: false,
  error: null,
  theme: savedTheme(),
  cursorHarness: null,
  cursorBusy: false,
  zedHarness: null,
  zedBusy: false,
  workspaceExtension: null,
  workspaceExtensionBusy: false,
  workspaceExtensionError: null,
  pluginRuntime: null,
  plugins: [],
};

const listeners = new Set<() => void>();
let refreshSequence = 0;

function update(patch: Partial<AppSnapshot>) {
  snapshot = { ...snapshot, ...patch };
  listeners.forEach((listener) => listener());
}

async function perform(task: () => Promise<void>) {
  update({ error: null });
  try {
    await task();
  } catch (cause) {
    update({ error: cause instanceof Error ? cause.message : String(cause) });
  }
}

export const appStore = {
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  getSnapshot: () => snapshot,

  async refresh() {
    const generation = ++refreshSequence;
    update({ busy: true, error: null });
    try {
      const [models, calls, overview, settings, ports, modelPrices, cursorHarness, zedHarness, workspaceExtension, pluginRuntime, plugins] = await Promise.all([
        api.models(),
        api.calls(),
        api.overview(),
        api.observability(),
        api.ports(),
        api.modelPrices(),
        api.cursorHarness(),
        api.zedHarness(),
        api.workspaceExtensionStatus(),
        api.pluginRuntime(),
        api.plugins(),
      ]);
      // Ignore superseded refreshes so an earlier slow response never overwrites newer state.
      if (generation === refreshSequence) {
        update({ models, calls, overview, detailed: settings.detailed, ports, modelPrices, cursorHarness, zedHarness, workspaceExtension, pluginRuntime, plugins });
      }
    } catch (cause) {
      if (generation === refreshSequence) {
        update({ error: cause instanceof Error ? cause.message : String(cause) });
      }
    } finally {
      if (generation === refreshSequence) {
        update({ busy: false });
      }
    }
  },

  async updateZedHarness(input: UpdateZedHarnessInput) {
    update({ zedBusy: true, error: null });
    try {
      const zedHarness = await api.updateZedHarness(input);
      update({ zedHarness });
      return zedHarness;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return null;
    } finally {
      update({ zedBusy: false });
    }
  },

  async deleteModel(modelHash: string) {
    await perform(async () => {
      await api.deleteModel(modelHash);
      await appStore.refresh();
    });
  },

  async initializeCursorCa() {
    update({ cursorBusy: true, error: null });
    try {
      const status = await api.initializeCursorCa();
      update({ cursorHarness: status });
      return status;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return null;
    } finally { update({ cursorBusy: false }); }
  },
  async initializePluginRuntime() {
    update({ error: null });
    try {
      const pluginRuntime = await api.initializePluginRuntime();
      update({ pluginRuntime });
      return pluginRuntime;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return null;
    }
  },
  async refreshPluginRuntime() {
    try {
      const wasReady = snapshot.pluginRuntime?.state === "ready";
      const pluginRuntime = await api.pluginRuntime();
      update({ pluginRuntime });
      if (!wasReady && pluginRuntime.state === "ready") {
        const plugins = await api.plugins();
        update({ plugins });
      }
      return pluginRuntime;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return null;
    }
  },
  async cancelPluginRuntimeInitialization() {
    try {
      const pluginRuntime = await api.cancelPluginRuntimeInitialization();
      update({ pluginRuntime });
      return pluginRuntime;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return null;
    }
  },
  async refreshPlugins() {
    try {
      update({ plugins: await api.plugins() });
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
    }
  },
  async removePluginConfiguration(pluginId: string) {
    await perform(async () => {
      await api.removePluginConfiguration(pluginId);
      update({ plugins: await api.plugins() });
    });
  },
  async setCursorEnabled(enabled: boolean) {
    update({ cursorBusy: true, error: null });
    try { update({ cursorHarness: await api.setCursorEnabled(enabled) }); }
    catch (cause) { update({ error: cause instanceof Error ? cause.message : String(cause) }); }
    finally { update({ cursorBusy: false }); }
  },
  async installWorkspaceExtension() {
    update({ workspaceExtensionBusy: true, workspaceExtensionError: null });
    try {
      update({ workspaceExtension: await api.installWorkspaceExtension() });
      return true;
    } catch (cause) {
      update({ workspaceExtensionError: cause instanceof Error ? cause.message : String(cause) });
      return false;
    } finally {
      update({ workspaceExtensionBusy: false });
    }
  },
  async saveWorkspaceExtensionVsix() {
    update({ workspaceExtensionBusy: true, workspaceExtensionError: null });
    try {
      return (await api.saveWorkspaceExtensionVsix()).saved_to;
    } catch (cause) {
      update({ workspaceExtensionError: cause instanceof Error ? cause.message : String(cause) });
      return null;
    } finally {
      update({ workspaceExtensionBusy: false });
    }
  },
  async createModels(models: ModelInput[]) {
    update({ cursorBusy: true, error: null });
    try {
      const created = await api.createModels(models);
      await appStore.refresh();
      return created;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return null;
    } finally { update({ cursorBusy: false }); }
  },
  async importV0049Models() {
    update({ cursorBusy: true, error: null });
    try {
      const result = await api.importV0049Models();
      await appStore.refresh();
      return result;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return null;
    } finally { update({ cursorBusy: false }); }
  },
  async updateCursorModel(hash: string, model: ModelInput) {
    update({ cursorBusy: true, error: null });
    try {
      const updated = await api.updateModel(hash, model);
      await appStore.refresh();
      return updated;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return null;
    } finally { update({ cursorBusy: false }); }
  },
  async reorderCursorModels(modelHashes: string[]) {
    const previous = snapshot.models;
    const manual = previous.filter(model => !model.gateway_capabilities);
    const byHash = new Map(manual.map((model) => [model.model_hash, model]));
    if (modelHashes.length !== manual.length || new Set(modelHashes).size !== manual.length) {
      update({ error: t("模型配置已发生变化，请刷新后重试") });
      return false;
    }
    const reordered: Model[] = [];
    for (const [index, hash] of modelHashes.entries()) {
      const model = byHash.get(hash);
      if (!model) {
        update({ error: t("模型配置已发生变化，请刷新后重试") });
        return false;
      }
      reordered.push({ ...model, sort_order: index + 1 });
    }
    update({ models: [...reordered, ...previous.filter(model => model.gateway_capabilities)], cursorBusy: true, error: null });
    try {
      update({ models: await api.reorderModels(modelHashes) });
      return true;
    } catch (cause) {
      update({
        models: previous,
        error: cause instanceof Error ? cause.message : String(cause),
      });
      return false;
    } finally {
      update({ cursorBusy: false });
    }
  },

  async refreshCalls() {
    try {
      update({ calls: await api.calls() });
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
    }
  },

  async refreshModelPrices() {
    try {
      update({ modelPrices: await api.modelPrices() });
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
    }
  },

  async openCallDetails(callId: string) {
    await perform(() => api.openCallDetails(callId));
  },

  async updateDetailed(detailed: boolean) {
    await perform(async () => update(await api.setObservability(detailed)));
  },
  async updatePorts(ports: PortSettings) {
    try {
      update({ error: null });
      update({ ports: await api.setPorts(ports) });
      return true;
    } catch (cause) {
      update({ error: cause instanceof Error ? cause.message : String(cause) });
      return false;
    }
  },
  selectTheme(theme: ThemeId, origin?: { x: number; y: number }) {
    try {
      localStorage.setItem("cursor-byok.theme", theme);
    } catch {
      // Theme still switches for the active session if storage is unavailable.
    }
    applyTheme(theme, origin);
    update({ theme });
  },
};

export function useAppStore() {
  return useSyncExternalStore(appStore.subscribe, appStore.getSnapshot);
}
