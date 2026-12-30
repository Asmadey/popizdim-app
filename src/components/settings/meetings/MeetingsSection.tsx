import React from "react";
import { useTranslation } from "react-i18next";
import { useMeetingStore } from "@/stores/meetingStore";
import { Notices } from "../../meetings/Notice";
import { Tabs } from "../../meetings/Tabs";
import "../../meetings/meetings.css";
import { MeetingList } from "./MeetingList";
import { MeetingSettings } from "./MeetingSettings";

/** The section: all meetings, and the settings of the recording. */
export const MeetingsSection: React.FC = () => {
  const { t } = useTranslation();
  const { tab, setTab } = useMeetingStore();
  return (
    <div className="mx-auto w-full max-w-3xl">
      <div className="meet-ui mb-3">
        <Tabs
          label={t("settings.meetings.title")}
          tabs={[
            { id: "meetings", label: t("settings.meetings.tabs.list") },
            { id: "settings", label: t("settings.meetings.tabs.settings") },
          ]}
          selected={tab}
          onSelect={setTab}
        />
      </div>
      <div role="tabpanel" aria-labelledby={`tab-${tab}`}>
        {tab === "meetings" ? <MeetingList /> : <MeetingSettings />}
      </div>
      <Notices />
    </div>
  );
};
