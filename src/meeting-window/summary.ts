import type { AppSettings } from "@/bindings";

const APPLE_PROVIDER_ID = "apple_intelligence";
const CUSTOM_PROVIDER_ID = "custom";

export interface Summary {
  providerId: string;
  /** The provider's name, for the person. */
  provider: string;
  model: string;
  needsKey: boolean;
  needsModel: boolean;
  /** Nothing leaves this computer. */
  local: boolean;
}

const isLocalUrl = (url: string): boolean => {
  try {
    return /^(localhost|127\.\d+\.\d+\.\d+|\[::1\])$/.test(
      new URL(url).hostname,
    );
  } catch {
    return false;
  }
};

const describe = (settings: AppSettings, providerId: string): Summary => {
  const provider = settings.post_process_providers?.find(
    (each) => each.id === providerId,
  );
  const apple = providerId === APPLE_PROVIDER_ID;
  const custom = providerId === CUSTOM_PROVIDER_ID;
  const model = settings.meeting_summary_models?.[providerId] ?? "";
  return {
    providerId,
    provider: provider?.label ?? providerId,
    model,
    needsKey:
      !apple && !custom && !settings.post_process_api_keys?.[providerId],
    needsModel: !apple,
    // A local Ollama passes its ":cloud" models on to its own servers.
    local:
      apple ||
      (custom &&
        isLocalUrl(provider?.base_url ?? "") &&
        !model.endsWith("cloud")),
  };
};

/** Who writes the notes and answers in the chat: the summary's settings. */
export const summaryOf = (settings: AppSettings): Summary =>
  describe(
    settings,
    settings.meeting_summary_provider_id ||
      (settings.post_process_providers?.[0]?.id ?? ""),
  );

/** Providers that can be asked right away. */
export const readyProviders = (settings: AppSettings): Summary[] =>
  (settings.post_process_providers ?? [])
    .map((provider) => describe(settings, provider.id))
    .filter((each) => !each.needsKey);
