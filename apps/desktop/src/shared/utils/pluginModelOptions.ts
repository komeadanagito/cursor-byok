import { pluginText, type PluginDescriptor, type PluginModelDescriptor } from "../api";
import type { ModelSelectOption } from "../ui/ModelSelect";
import { flatColorOrganizationIcon } from "../ui/icons";

function stripTrailingOneM(modelId: string): string {
  const trimmed = modelId.trim();
  return trimmed.toLowerCase().endsWith("[1m]") ? trimmed.slice(0, -4).trimEnd() : trimmed;
}

export function pluginModelOptions(
  plugins: PluginDescriptor[],
  locale: string,
  filterPluginId?: string,
): ModelSelectOption[] {
  const options: ModelSelectOption[] = [];
  for (const plugin of plugins) {
    if (filterPluginId && plugin.id !== filterPluginId) continue;
    for (const provider of plugin.providers) {
      if (!provider.configured) continue;
      const group = pluginText(provider.displayName, locale) || plugin.name;
      for (const model of provider.models) {
        if (!model.enabled) continue;
        options.push({
          value: model.id,
          label: model.displayName,
          group,
          iconSrc: model.icon || plugin.icon || undefined,
          icon: model.icon || plugin.icon ? undefined : flatColorOrganizationIcon,
        });
      }
    }
  }
  return options;
}

export function findPluginModel(
  plugins: PluginDescriptor[],
  rawModelId: string,
): PluginModelDescriptor | undefined {
  const normalized = stripTrailingOneM(rawModelId);
  if (!normalized) return undefined;
  for (const plugin of plugins) {
    for (const provider of plugin.providers) {
      for (const model of provider.models) {
        if (model.id === normalized) return model;
      }
    }
  }
  return undefined;
}
