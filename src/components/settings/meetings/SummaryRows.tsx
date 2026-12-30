import React, { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { RefreshCcw } from "lucide-react";
import { commands } from "@/bindings";
import { useSettingsStore } from "@/stores/settingsStore";

import { Alert } from "../../ui/Alert";
import { Button } from "../../ui/Button";
import { Dropdown } from "../../ui/Dropdown";
import { Select } from "../../ui/Select";
import { Textarea } from "../../ui/Textarea";
import { DraftInput, Row, StatusLine } from "./rows";
import type { MeetingSettings } from "./useMeetingSettings";

const APPLE_PROVIDER_ID = "apple_intelligence";
const CUSTOM_PROVIDER_ID = "custom";
const NO_MODELS: string[] = [];

interface SummaryRowsProps {
  settings: MeetingSettings;
  update: (patch: Partial<MeetingSettings>) => Promise<void>;
  /** False while the rows are switched off: nothing is requested then. */
  active: boolean;
}

/**
 * Provider, key, model and prompt of the summary. The provider, the model and
 * the prompt are its own; the keys are the ones of post-processing.
 */
export const SummaryRows: React.FC<SummaryRowsProps> = ({
  settings,
  update,
  active,
}) => {
  const { t } = useTranslation();
  const app = useSettingsStore((state) => state.settings);
  const saveKey = useSettingsStore((state) => state.updatePostProcessApiKey);
  const saveBaseUrl = useSettingsStore(
    (state) => state.updatePostProcessBaseUrl,
  );
  const setNames = useSettingsStore(
    (state) => state.setPostProcessModelOptions,
  );

  const providers = app?.post_process_providers ?? [];
  const provider =
    providers.find((p) => p.id === settings.meeting_summary_provider_id) ??
    providers[0];
  const providerId = provider?.id ?? "";
  const isApple = providerId === APPLE_PROVIDER_ID;
  const isCustom = providerId === CUSTOM_PROVIDER_ID;
  const apiKey = app?.post_process_api_keys?.[providerId] ?? "";
  const baseUrl = provider?.base_url ?? "";
  const model = settings.meeting_summary_models[providerId] ?? "";
  const names = useSettingsStore(
    (state) => state.postProcessModelOptions[providerId] ?? NO_MODELS,
  );

  const needsKey = !isCustom && !isApple && !apiKey;
  const canFetch =
    !!providerId && !isApple && !needsKey && (!isCustom || !!baseUrl);

  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [appleMissing, setAppleMissing] = useState(false);
  const requestRef = useRef(0);

  const load = useCallback(async () => {
    const request = ++requestRef.current;
    setLoading(true);
    setError(null);
    const result = await commands
      .fetchPostProcessModels(providerId)
      .catch((e: unknown) => ({ status: "error" as const, error: String(e) }));
    // An answer for a provider or a key that is no longer chosen.
    if (request !== requestRef.current) return;
    setLoading(false);
    if (result.status === "ok") setNames(providerId, result.data);
    else setError(result.error);
  }, [providerId, setNames]);

  useEffect(() => {
    setError(null);
    setLoading(false);
    if (active && canFetch) {
      const cached =
        useSettingsStore.getState().postProcessModelOptions[providerId];
      if (!cached?.length) void load();
    }
    return () => {
      requestRef.current++;
    };
  }, [active, canFetch, providerId, apiKey, baseUrl, load]);

  useEffect(() => {
    setAppleMissing(false);
    if (!active || !isApple) return;
    commands
      .checkAppleIntelligenceAvailable()
      .then((available) => setAppleMissing(!available))
      .catch(() => {});
  }, [active, isApple]);

  const [prompt, setPrompt] = useState(settings.meeting_summary_prompt);
  useEffect(
    () => setPrompt(settings.meeting_summary_prompt),
    [settings.meeting_summary_prompt],
  );

  const chooseModel = (name: string) =>
    update({
      meeting_summary_models: {
        ...settings.meeting_summary_models,
        [providerId]: name,
      },
    });

  const options = [...new Set(model ? [...names, model] : names)].map(
    (name) => ({ value: name, label: name }),
  );
  const placeholder = needsKey
    ? t("settings.meetings.summary.modelNeedsKey")
    : loading
      ? t("settings.meetings.summary.modelLoading")
      : t("settings.meetings.summary.modelChoose");
  const select = {
    asField: true,
    className: "w-[190px] min-[740px]:w-[280px]",
    ariaLabel: t("settings.postProcessing.api.model.title"),
    value: canFetch ? model || null : null,
    options,
    placeholder,
    disabled: !canFetch || (loading && !model),
    isLoading: loading,
    isClearable: false,
    noOptionsMessage: loading
      ? t("settings.meetings.summary.modelLoading")
      : t("settings.meetings.summary.modelNotFound"),
    onChange: (name: string | null) => {
      if (name) void chooseModel(name);
    },
  };

  return (
    <>
      <Row title={t("settings.postProcessing.api.provider.title")}>
        <Dropdown
          ariaLabel={t("settings.postProcessing.api.provider.title")}
          options={providers.map((p) => ({ value: p.id, label: p.label }))}
          selectedValue={providerId}
          onSelect={(id) => update({ meeting_summary_provider_id: id })}
        />
      </Row>

      {isApple && appleMissing && (
        <Alert variant="error" contained>
          {t("settings.postProcessing.api.appleIntelligence.unavailable")}
        </Alert>
      )}

      {isCustom && (
        <Row title={t("settings.postProcessing.api.baseUrl.title")}>
          <DraftInput
            label={t("settings.postProcessing.api.baseUrl.title")}
            value={baseUrl}
            placeholder={t("settings.postProcessing.api.baseUrl.placeholder")}
            onCommit={(value) => {
              if (value) void saveBaseUrl(providerId, value);
            }}
          />
        </Row>
      )}

      {!isApple && (
        <Row
          title={t("settings.postProcessing.api.apiKey.title")}
          tip={t("settings.meetings.summary.apiKeyDescription")}
        >
          <DraftInput
            key={providerId}
            type="password"
            label={t("settings.postProcessing.api.apiKey.title")}
            value={apiKey}
            placeholder={t("settings.postProcessing.api.apiKey.placeholder")}
            onCommit={(value) => saveKey(providerId, value)}
          />
        </Row>
      )}

      {!isApple && (
        <div>
          <Row
            title={t("settings.postProcessing.api.model.title")}
            tip={t("settings.meetings.summary.modelDescription")}
          >
            {/* The name is typed by hand only where no list can be had. */}
            {isCustom || error ? (
              <Select
                {...select}
                isCreatable
                onCreateOption={(name) => void chooseModel(name.trim())}
                formatCreateLabel={(name) =>
                  t("settings.meetings.summary.modelUse", { name })
                }
              />
            ) : (
              <Select {...select} />
            )}
            <Button
              variant="secondary"
              className="flex h-8 w-9 shrink-0 items-center justify-center px-0!"
              onClick={() => load()}
              disabled={!canFetch || loading}
              title={t("settings.postProcessing.api.model.refreshModels")}
              aria-label={t("settings.postProcessing.api.model.refreshModels")}
            >
              <RefreshCcw
                className={`h-4 w-4 ${loading ? "animate-spin" : ""}`}
              />
            </Button>
          </Row>
          <StatusLine
            tone="error"
            text={
              error && t("settings.meetings.summary.modelFailed", { error })
            }
          />
        </div>
      )}

      <div className="px-4 py-3">
        <label htmlFor="meeting-summary-prompt" className="text-sm font-medium">
          {t("settings.meetings.summary.prompt")}
        </label>
        <Textarea
          id="meeting-summary-prompt"
          value={prompt}
          onChange={(event) => setPrompt(event.target.value)}
          onBlur={() => {
            if (prompt !== settings.meeting_summary_prompt)
              void update({ meeting_summary_prompt: prompt });
          }}
          className="mt-2 block h-[124px] w-full font-normal!"
        />
      </div>
    </>
  );
};
