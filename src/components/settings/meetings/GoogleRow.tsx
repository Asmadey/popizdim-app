import React, { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { useMeetingStore } from "@/stores/meetingStore";
import { Button } from "../../ui/Button";
import { ToggleSwitch } from "../../ui/ToggleSwitch";
import { Row, StatusLine } from "./rows";
import type { MeetingSettings } from "./useMeetingSettings";

export const GoogleRow: React.FC<{
  settings: MeetingSettings;
  update: (patch: Partial<MeetingSettings>) => Promise<void>;
}> = ({ settings, update }) => {
  const { t } = useTranslation();
  const { google, googleBusy, googleError, refreshGoogle, toggleGoogle } =
    useMeetingStore();

  useEffect(() => {
    void refreshGoogle();
  }, [refreshGoogle]);

  const email = google?.email;
  const unavailable = google?.available === false;

  let text: string | null = null;
  if (googleError)
    text = t("settings.meetings.google.failed", { error: googleError });
  else if (unavailable) text = t("settings.meetings.google.unavailable");
  else if (email) text = t("settings.meetings.google.connected", { email });

  return (
    <>
      <div>
        <Row
          title={t("settings.meetings.google.account")}
          tip={t("settings.meetings.google.accountDescription")}
        >
          <Button
            variant="secondary"
            onClick={toggleGoogle}
            disabled={!google || googleBusy || (unavailable && !email)}
          >
            {googleBusy && !email
              ? t("settings.meetings.google.connecting")
              : email
                ? t("settings.meetings.google.disconnect")
                : t("settings.meetings.google.connect")}
          </Button>
        </Row>
        <StatusLine tone={googleError ? "error" : "plain"} text={text} />
      </div>
      {email && (
        <ToggleSwitch
          checked={settings.meeting_google_link}
          onChange={(value) => update({ meeting_google_link: value })}
          label={t("settings.meetings.google.byLink")}
          description={t("settings.meetings.google.byLinkDescription")}
          grouped
        />
      )}
    </>
  );
};
