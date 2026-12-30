import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "@/bindings";
import { Button } from "../../ui/Button";
import { AuthorRow } from "./AuthorRow";
import { DraftInput, Row, StatusLine } from "./rows";
import {
  meetingSettingsSaved,
  type MeetingSettings,
} from "./useMeetingSettings";

type Check =
  | { state: "idle" | "empty" | "checking" | "ok" }
  | { state: "failed"; error: string };

interface CabinetRowsProps {
  settings: MeetingSettings;
  update: (patch: Partial<MeetingSettings>) => Promise<void>;
  showAuthor: boolean;
}

export const CabinetRows: React.FC<CabinetRowsProps> = ({
  settings,
  update,
  showAuthor,
}) => {
  const { t } = useTranslation();
  const url = settings.meeting_cabinet_url;
  const key = settings.meeting_cabinet_key;
  const [check, setCheck] = useState<Check>({ state: "idle" });
  const requestRef = useRef(0);

  // The result belongs to the address and the key it was made with.
  useEffect(() => {
    requestRef.current++;
    setCheck({ state: "idle" });
  }, [url, key]);

  const run = async () => {
    // Not a disabled button: it would swallow the click that leaves the field.
    if (!url || !key) return setCheck({ state: "empty" });
    const request = ++requestRef.current;
    setCheck({ state: "checking" });
    await meetingSettingsSaved();
    const result = await commands.checkCabinet();
    if (request !== requestRef.current) return;
    setCheck(
      result.status === "ok"
        ? { state: "ok" }
        : { state: "failed", error: result.error },
    );
  };

  const text = {
    idle: t("settings.meetings.cabinet.checkHint"),
    empty: t("settings.meetings.cabinet.fillFirst"),
    checking: t("settings.meetings.cabinet.checking"),
    ok: t("settings.meetings.cabinet.ok"),
    failed: t("settings.meetings.cabinet.failed", {
      error: check.state === "failed" ? check.error : "",
    }),
  }[check.state];

  return (
    <>
      <Row title={t("settings.meetings.cabinet.url")}>
        <DraftInput
          label={t("settings.meetings.cabinet.url")}
          value={url}
          placeholder="https://…vercel.app"
          onCommit={(value) => update({ meeting_cabinet_url: value })}
        />
      </Row>
      <Row title={t("settings.meetings.cabinet.key")}>
        <DraftInput
          type="password"
          label={t("settings.meetings.cabinet.key")}
          value={key}
          placeholder={t("settings.meetings.cabinet.keyPlaceholder")}
          onCommit={(value) => update({ meeting_cabinet_key: value })}
        />
      </Row>
      {showAuthor && <AuthorRow settings={settings} update={update} />}
      <div className="pt-3">
        <StatusLine
          tone={check.state === "failed" ? "error" : "plain"}
          text={text}
        >
          <Button
            variant="secondary"
            size="sm"
            className="shrink-0 text-text"
            onClick={run}
            disabled={check.state === "checking"}
          >
            {t("settings.meetings.cabinet.check")}
          </Button>
        </StatusLine>
      </div>
    </>
  );
};
