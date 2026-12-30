import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { copyLink, openPage } from "@/components/meetings/actions";
import { IconButton, MeetingIcon } from "@/components/meetings/MeetingIcon";
import { notesAreOffered, upload, useMeetingWindow } from "./store";

const COPIED_SHOWN_MS = 1500;

/** The name opens the page; the chain copies its link and is a tick a while. */
const SharePill: React.FC<{ name: string; url: string; note: string }> = ({
  name,
  url,
  note,
}) => {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);
  const timer = useRef(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return (
    <span className="pill">
      <button
        type="button"
        className="one"
        title={name}
        onClick={() => openPage(url)}
      >
        {name}
      </button>
      <IconButton
        className="chain"
        icon={copied ? "check" : "link"}
        label={t("meetingWindow.cloud.copyLink", { name })}
        onClick={async () => {
          if (!(await copyLink(url))) return;
          setCopied(true);
          window.clearTimeout(timer.current);
          timer.current = window.setTimeout(
            () => setCopied(false),
            COPIED_SHOWN_MS,
          );
        }}
      />
      <span role="status" dir="auto">
        {copied && (
          <span className="tip">
            <b>{t("meetingWindow.cloud.linkCopied")}</b>
            <small>{note}</small>
          </span>
        )}
      </span>
    </span>
  );
};

export const CloudButtons: React.FC = () => {
  const { t } = useTranslation();
  const item = useMeetingWindow((state) => state.meeting?.item);
  const offer = useMeetingWindow(notesAreOffered);
  const writing = useMeetingWindow((state) => state.writing);
  if (!item || writing || item.state === "recording") return null;
  const { cloud, cabinet_url, google_url, google_open } = item;
  if (cloud === "busy")
    return (
      <button type="button" className="btn sm" disabled>
        <span className="spin" />
        <span>{t("meetingWindow.cloud.busy")}</span>
      </button>
    );

  const linked = !!cabinet_url || !!google_url;
  // The whole name, and what is shown next to the pills.
  const [label, text] = {
    off: [],
    done: [],
    // The offer to write notes comes first.
    none: offer ? [] : [t("meetingWindow.cloud.upload")],
    old: [
      t("meetingWindow.cloud.update"),
      t("meetingWindow.cloud.updateShort"),
    ],
    failed: [
      t("meetingWindow.cloud.failed"),
      linked ? t("meetingWindow.failed.retry") : undefined,
    ],
  }[cloud];
  const uploaded = t("meetingWindow.cloud.done");
  return (
    <>
      {cloud === "done" && (
        <span
          className={`okcloud ${linked ? "spare" : ""}`}
          role="img"
          aria-label={uploaded}
          title={uploaded}
        >
          <MeetingIcon name="cloudok" />
        </span>
      )}
      {label && (
        <button
          type="button"
          className="btn sm"
          aria-label={label}
          title={(cloud === "failed" && item.error) || label}
          onClick={() => upload()}
        >
          <MeetingIcon name="cloud" />
          <span className={linked ? "spare" : ""}>{text ?? label}</span>
        </button>
      )}
      {cabinet_url && (
        <SharePill
          name={t("meetingWindow.cloud.cabinet")}
          url={cabinet_url}
          note={t("meetingWindow.cloud.afterSignIn")}
        />
      )}
      {google_url && (
        <SharePill
          name={t("meetingWindow.cloud.google")}
          url={google_url}
          note={t(
            google_open
              ? "meetingWindow.cloud.anyone"
              : "meetingWindow.cloud.onlyYou",
          )}
        />
      )}
    </>
  );
};
