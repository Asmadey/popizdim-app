import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { homeDir } from "@tauri-apps/api/path";
import { open } from "@tauri-apps/plugin-dialog";
import { useMeetingStore } from "@/stores/meetingStore";
import { useSettingsStore } from "@/stores/settingsStore";
import type { MeetingAudioRetention, MeetingFormat } from "@/bindings";
import { Button } from "../../ui/Button";
import { Dropdown } from "../../ui/Dropdown";
import { SettingsGroup } from "../../ui/SettingsGroup";
import { ToggleSwitch } from "../../ui/ToggleSwitch";
import { AuthorRow } from "./AuthorRow";
import { CabinetRows } from "./CabinetRows";
import { GoogleRow } from "./GoogleRow";
import { MeetingShortcut } from "./MeetingShortcut";
import { SpeakerModelRow } from "./SpeakerModelRow";
import { SummaryRows } from "./SummaryRows";
import { inertWhen, Row, SwitchedGroup } from "./rows";
import { useMeetingSettings } from "./useMeetingSettings";

// The backend's own default, shown while no folder is chosen.
const DEFAULT_DIR = "~/Downloads/Встречи";
const SYSTEM_MICROPHONE = "";
const GOOGLE_DOCS = "Google Docs";
const FORMATS: { value: MeetingFormat; label: string }[] = [
  { value: "md", label: "Markdown" },
  { value: "txt", label: "TXT" },
];
const RETENTIONS: MeetingAudioRetention[] = [
  "days30",
  "days7",
  "days90",
  "never",
];

/** One folder for all meetings, shown as "Downloads › Встречи". */
const FolderRow: React.FC<{
  path: string | null;
  onPick: (path: string) => void;
}> = ({ path, onPick }) => {
  const { t } = useTranslation();
  const [home, setHome] = useState("");
  useEffect(() => {
    homeDir()
      .then((dir) => setHome(dir.replace(/\/$/, "")))
      .catch(() => {});
  }, []);

  const title = t("settings.meetings.files.folder");
  const full = path || (home ? DEFAULT_DIR.replace("~", home) : DEFAULT_DIR);
  // The name alone leaves the note on one line; the tooltip has the whole path.
  const name = full.split("/").filter(Boolean).pop() ?? full;
  const shown = name === "Downloads" ? t("meetingPopup.downloads") : name;

  const pick = async () => {
    const picked = await open({ directory: true, defaultPath: full, title });
    if (typeof picked === "string") onPick(picked);
  };

  return (
    <Row title={title} note={t("settings.meetings.files.folderNote")}>
      <span className="max-w-[180px] truncate text-sm" title={full}>
        {shown}
      </span>
      <Button
        variant="secondary"
        className="shrink-0"
        onClick={pick}
        aria-label={`${t("settings.meetings.files.choose")}: ${title}`}
      >
        {t("settings.meetings.files.choose")}
      </Button>
    </Row>
  );
};

export const MeetingSettings: React.FC = () => {
  const { t } = useTranslation();
  const { settings, update } = useMeetingSettings();
  const audioDevices = useSettingsStore((state) => state.audioDevices);
  const refreshAudioDevices = useSettingsStore(
    (state) => state.refreshAudioDevices,
  );
  const googleEmail = useMeetingStore((state) => state.google?.email);
  const on = settings.meeting_enabled;
  // The rows of the cabinet cannot be used while it is off, but documents in
  // Google Docs have the owner's name too.
  const authorAtGoogle = !settings.meeting_cabinet_enabled && !!googleEmail;

  const microphone = settings.meeting_microphone;
  const names = audioDevices
    .map((device) => device.name)
    .filter((name) => name.toLowerCase() !== "default");
  // A chosen microphone stays in the list while it is unplugged.
  if (microphone && !names.includes(microphone)) names.push(microphone);

  return (
    <div className="mx-auto w-full max-w-3xl space-y-6">
      <SettingsGroup>
        <ToggleSwitch
          checked={on}
          onChange={(meeting_enabled) => update({ meeting_enabled })}
          label={t("settings.meetings.title")}
          description={t("settings.meetings.description")}
          grouped
        />
      </SettingsGroup>

      <div
        className={`space-y-6 ${on ? "" : "settings-dimmed"}`}
        aria-disabled={!on}
        {...inertWhen(!on)}
      >
        <SettingsGroup title={t("settings.meetings.recording")}>
          <MeetingShortcut />
          <Row
            title={t("settings.meetings.microphone.title")}
            tip={t("settings.meetings.microphone.description")}
          >
            <Dropdown
              ariaLabel={t("settings.meetings.microphone.title")}
              className="w-[200px] min-[740px]:w-[230px]"
              options={[
                {
                  value: SYSTEM_MICROPHONE,
                  label: t("settings.meetings.microphone.system"),
                },
                ...names.map((name) => ({ value: name, label: name })),
              ]}
              selectedValue={microphone ?? SYSTEM_MICROPHONE}
              onSelect={(name) => update({ meeting_microphone: name || null })}
              onOpen={refreshAudioDevices}
            />
          </Row>
        </SettingsGroup>

        <SettingsGroup title={t("settings.meetings.calls.title")}>
          <ToggleSwitch
            checked={settings.meeting_offer_calls}
            onChange={(value) => update({ meeting_offer_calls: value })}
            label={t("settings.meetings.calls.offer")}
            description={t("settings.meetings.calls.offerNote")}
            descriptionMode="note"
            grouped
          />
          <ToggleSwitch
            checked={settings.meeting_auto_start}
            onChange={(value) => update({ meeting_auto_start: value })}
            disabled={!settings.meeting_offer_calls}
            label={t("settings.meetings.calls.auto")}
            description={t("settings.meetings.calls.autoNote")}
            descriptionMode="note"
            grouped
          />
        </SettingsGroup>

        <SettingsGroup title={t("settings.meetings.files.title")}>
          <FolderRow
            path={settings.meeting_transcripts_dir}
            onPick={(dir) => update({ meeting_transcripts_dir: dir })}
          />
          <Row title={t("settings.meetings.files.format")}>
            <Dropdown
              ariaLabel={t("settings.meetings.files.format")}
              options={FORMATS}
              selectedValue={settings.meeting_format}
              onSelect={(value) =>
                update({ meeting_format: value as MeetingFormat })
              }
            />
          </Row>
          <Row
            title={t("settings.meetings.files.retention")}
            note={t("settings.meetings.files.retentionDescription")}
          >
            <Dropdown
              ariaLabel={t("settings.meetings.files.retention")}
              options={RETENTIONS.map((value) => ({
                value,
                label: t(`settings.meetings.files.${value}`),
              }))}
              selectedValue={settings.meeting_audio_retention}
              onSelect={(value) =>
                update({
                  meeting_audio_retention: value as MeetingAudioRetention,
                })
              }
            />
          </Row>
        </SettingsGroup>

        <SwitchedGroup
          title={t("settings.meetings.speakers.title")}
          label={t("settings.meetings.speakers.enable")}
          tip={t("settings.meetings.speakers.enableDescription")}
          checked={settings.meeting_diarization}
          sectionOff={!on}
          onChange={(value) => update({ meeting_diarization: value })}
        >
          <SpeakerModelRow />
        </SwitchedGroup>

        {/* The rows stay in use with the switch off: the button that creates
            notes and the chat take the provider, key and model from here. */}
        <SettingsGroup title={t("settings.meetings.summary.title")}>
          <ToggleSwitch
            checked={settings.meeting_summary_enabled}
            onChange={(value) => update({ meeting_summary_enabled: value })}
            label={t("settings.meetings.summary.enable")}
            description={t("settings.meetings.summary.enableDescription")}
            grouped
          />
          <SummaryRows settings={settings} update={update} active={on} />
        </SettingsGroup>

        <SwitchedGroup
          title={t("settings.meetings.cabinet.title")}
          label={t("settings.meetings.cabinet.enable")}
          tip={t("settings.meetings.cabinet.enableDescription")}
          checked={settings.meeting_cabinet_enabled}
          sectionOff={!on}
          onChange={(value) => update({ meeting_cabinet_enabled: value })}
        >
          <CabinetRows
            settings={settings}
            update={update}
            showAuthor={!authorAtGoogle}
          />
        </SwitchedGroup>

        <SettingsGroup title={GOOGLE_DOCS}>
          <GoogleRow settings={settings} update={update} />
          {authorAtGoogle && <AuthorRow settings={settings} update={update} />}
        </SettingsGroup>
      </div>
    </div>
  );
};
