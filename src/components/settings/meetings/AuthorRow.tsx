import React from "react";
import { useTranslation } from "react-i18next";
import { DraftInput, Row } from "./rows";
import type { MeetingSettings } from "./useMeetingSettings";

/** The owner's name, for the cabinet and for Google Docs. */
export const AuthorRow: React.FC<{
  settings: MeetingSettings;
  update: (patch: Partial<MeetingSettings>) => Promise<void>;
}> = ({ settings, update }) => {
  const { t } = useTranslation();
  return (
    <Row
      title={t("settings.meetings.cabinet.author")}
      tip={t("settings.meetings.cabinet.authorDescription")}
    >
      <DraftInput
        label={t("settings.meetings.cabinet.author")}
        value={settings.meeting_author}
        placeholder={t("settings.meetings.cabinet.authorPlaceholder")}
        onCommit={(value) => update({ meeting_author: value })}
      />
    </Row>
  );
};
