import { useCallback } from "react";
import { toast } from "sonner";
import { useTranslation } from "react-i18next";
import { commands, type AppSettings } from "@/bindings";
import { useSettingsStore } from "@/stores/settingsStore";

// The audio lies in the meeting's own folder now; the old setting is not used.
type MeetingKey = Exclude<
  Extract<keyof AppSettings, `meeting_${string}`>,
  "meeting_audio_dir"
>;
export type MeetingSettings = Required<Pick<AppSettings, MeetingKey>>;

// Writes go out one after another, so a slow one cannot overwrite a later one,
// and an action can wait for the fields committed just before it.
let queue: Promise<unknown> = Promise.resolve();
// What is on its way: a refresh of all settings meanwhile brings old values.
let pending: Partial<MeetingSettings> = {};

export const meetingSettingsSaved = (): Promise<unknown> => queue;

const merge = (patch: Partial<MeetingSettings>) =>
  useSettingsStore.setState((state) => ({
    settings: state.settings && {
      ...state.settings,
      ...patch,
    },
  }));

/** Meeting settings with the backend's defaults, and their saver. */
export const useMeetingSettings = () => {
  const { t } = useTranslation();
  const stored = useSettingsStore((state) => state.settings);

  const update = useCallback(
    (patch: Partial<MeetingSettings>): Promise<void> => {
      merge(patch);
      pending = { ...pending, ...patch };
      const run = async () => {
        const result = await commands.updateMeetingSettings(patch);
        const last = queue === next;
        if (result.status === "ok") {
          merge(pending);
          if (last) pending = {};
          return;
        }
        if (last) pending = {};
        toast.error(t("settings.meetings.saveFailed"), {
          description: result.error,
        });
        await useSettingsStore.getState().refreshSettings();
      };
      const next = queue.then(run);
      queue = next;
      return next;
    },
    [t],
  );

  const settings: MeetingSettings = {
    meeting_enabled: stored?.meeting_enabled ?? false,
    meeting_microphone: stored?.meeting_microphone ?? null,
    meeting_transcripts_dir: stored?.meeting_transcripts_dir ?? null,
    meeting_format: stored?.meeting_format ?? "md",
    meeting_audio_retention: stored?.meeting_audio_retention ?? "days30",
    meeting_diarization: stored?.meeting_diarization ?? true,
    meeting_summary_enabled: stored?.meeting_summary_enabled ?? false,
    meeting_summary_provider_id: stored?.meeting_summary_provider_id ?? "",
    meeting_summary_models: stored?.meeting_summary_models ?? {},
    meeting_summary_prompt: stored?.meeting_summary_prompt ?? "",
    meeting_cabinet_enabled: stored?.meeting_cabinet_enabled ?? false,
    meeting_cabinet_url: stored?.meeting_cabinet_url ?? "",
    meeting_cabinet_key: stored?.meeting_cabinet_key ?? "",
    meeting_author: stored?.meeting_author ?? "",
    meeting_offer_calls: stored?.meeting_offer_calls ?? true,
    meeting_auto_start: stored?.meeting_auto_start ?? false,
    meeting_google_link: stored?.meeting_google_link ?? false,
  };

  return { settings, update };
};
