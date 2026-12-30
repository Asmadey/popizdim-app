import React from "react";
import { useTranslation } from "react-i18next";
import { useSettings } from "../../hooks/useSettings";
import { ToggleSwitch } from "../ui/ToggleSwitch";
import { SpeakerModelRow } from "./meetings/SpeakerModelRow";

interface SpeakerDiarizationProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

/** "Speaker labels in files" toggle plus the speaker model's state. */
export const SpeakerDiarization: React.FC<SpeakerDiarizationProps> = ({
  descriptionMode = "tooltip",
  grouped = false,
}) => {
  const { t } = useTranslation();
  const { getSetting, updateSetting, isUpdating } = useSettings();
  const enabled = getSetting("diarization_enabled") ?? true;

  return (
    <>
      <ToggleSwitch
        checked={enabled}
        onChange={(next) => updateSetting("diarization_enabled", next)}
        isUpdating={isUpdating("diarization_enabled")}
        label={t("settings.advanced.diarization.title")}
        description={t("settings.advanced.diarization.description")}
        descriptionMode={descriptionMode}
        grouped={grouped}
      />
      {enabled && <SpeakerModelRow />}
    </>
  );
};
