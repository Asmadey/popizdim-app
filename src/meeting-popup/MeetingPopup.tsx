import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { openUrl } from "@tauri-apps/plugin-opener";
import { requestMicrophonePermission } from "tauri-plugin-macos-permissions-api";
import {
  Check,
  CloudOff,
  CloudUpload,
  MicOff,
  TriangleAlert,
  Users,
  type LucideIcon,
} from "lucide-react";
import {
  commands,
  events,
  type MeetingPopup as MeetingPopupState,
} from "@/bindings";
import { Button } from "@/components/ui/Button";
import { syncLanguageFromSettings } from "@/i18n";

const PRIVACY_PANE =
  "x-apple.systempreferences:com.apple.preference.security?Privacy_";

const TILES = {
  sky: ["#6fd3ff", "#0ea5e9"],
  green: ["#5ee0a0", "#16a34a"],
  red: ["#ff8a7a", "#dc2626"],
} as const;

type ActionResult = { status: "ok" } | { status: "error"; error: string };

interface Action {
  label: string;
  run: () => Promise<ActionResult | void>;
  primary?: boolean;
}

interface View {
  icon: LucideIcon;
  tile: keyof typeof TILES;
  title: string;
  file?: string;
  text?: string;
  actions: Action[];
  /** What Escape does. */
  close: Action["run"];
}

/** "42 min", "1 hr 12 min": the units come from the system's own language data. */
const formatDuration = (seconds: number, language: string): string => {
  const total = Math.max(1, Math.round(seconds / 60));
  const unit = (value: number, name: "hour" | "minute") =>
    new Intl.NumberFormat(language, {
      style: "unit",
      unit: name,
      unitDisplay: "short",
    }).format(value);
  const hours = Math.floor(total / 60);
  const minutes = total % 60;
  return [hours && unit(hours, "hour"), minutes && unit(minutes, "minute")]
    .filter(Boolean)
    .join(" ");
};

const dismiss = () => commands.dismissMeetingProblem();

const PopupCard: React.FC<{ popup: MeetingPopupState }> = ({ popup }) => {
  const { t, i18n } = useTranslation();
  const [withSummary, setWithSummary] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ text: string; error: boolean } | null>(
    null,
  );
  const panelRef = useRef<HTMLElement>(null);

  // The question names what is going to be sent, so it must know whether there
  // is a summary at all.
  useEffect(() => {
    commands
      .getAppSettings()
      .then((result) => {
        if (result.status !== "ok") return;
        setWithSummary(result.data.meeting_summary_enabled ?? false);
      })
      .catch(() => {});
  }, []);

  const parts = (popup.file ?? "").split("/").filter(Boolean);
  const fileName = parts.length ? parts[parts.length - 1] : popup.title;
  const folderName = parts.length > 1 ? parts[parts.length - 2] : "Downloads";
  const folder =
    folderName === "Downloads" ? t("meetingPopup.downloads") : folderName;

  const checkAccess = async (): Promise<ActionResult> => {
    const microphone = popup.lost === "mic";
    let granted = false;
    if (microphone) {
      granted = (await requestMicrophonePermission()) === true;
    } else {
      granted = await commands.requestSystemAudioPermission();
    }
    if (!granted) {
      await openUrl(
        PRIVACY_PANE + (microphone ? "Microphone" : "ScreenCapture"),
      ).catch(() => {});
    }
    setNote({
      text: t(
        granted ? "meetingPopup.lost.granted" : "meetingPopup.lost.denied",
      ),
      error: !granted,
    });
    return { status: "ok" };
  };

  const view = ((): View => {
    switch (popup.kind) {
      case "ask_upload": {
        const target =
          popup.targets.length > 1 ? "both" : (popup.targets[0] ?? "both");
        const what = withSummary ? "WithSummary" : "";
        const keep = () => commands.answerMeetingUpload(false);
        return {
          icon: CloudUpload,
          tile: "sky",
          title: t("meetingPopup.ask.title"),
          file: `\u2068${popup.title}\u2069 · ${formatDuration(popup.duration_secs, i18n.language)}`,
          text: [
            t(`meetingPopup.ask.${target}${what}`),
            !popup.audio_goes_to_cloud && t("meetingPopup.ask.audioStays"),
          ]
            .filter(Boolean)
            .join(" "),
          actions: [
            { label: t("meetingPopup.ask.keep"), run: keep },
            {
              label: t("meetingPopup.ask.upload"),
              run: () => commands.answerMeetingUpload(true),
              primary: true,
            },
          ],
          close: keep,
        };
      }
      case "source_lost": {
        const source = popup.lost === "mic" ? "mic" : "system";
        return {
          icon: MicOff,
          tile: "red",
          title: t(`meetingPopup.lost.${source}Title`),
          text: t(`meetingPopup.lost.${source}Text`),
          actions: [
            { label: t("meetingPopup.lost.check"), run: checkAccess },
            { label: t("meetingPopup.lost.ok"), run: dismiss },
          ],
          close: dismiss,
        };
      }
      case "done":
        return {
          icon: Check,
          tile: "green",
          title: t("meetingPopup.done.title"),
          file: fileName,
          text: t(
            popup.uploaded
              ? "meetingPopup.done.savedAndUploaded"
              : "meetingPopup.done.saved",
            { folder },
          ),
          actions: [
            {
              label: t("meetingPopup.done.reveal"),
              run: () => commands.revealMeetingFile(),
            },
            {
              label: t("meetingPopup.done.open"),
              run: () => commands.openMeetingFile(),
              primary: true,
            },
          ],
          close: dismiss,
        };
      case "upload_failed":
        return {
          icon: CloudOff,
          tile: "red",
          title: t("meetingPopup.uploadFailed.title"),
          file: fileName,
          text: t("meetingPopup.uploadFailed.text", { folder }),
          actions: [
            { label: t("meetingPopup.close"), run: dismiss },
            {
              label: t("meetingPopup.uploadFailed.retry"),
              run: () => commands.uploadLastMeeting(),
              primary: true,
            },
          ],
          close: dismiss,
        };
      case "failed":
        return {
          icon: TriangleAlert,
          tile: "red",
          title: t("meetingPopup.failed.title"),
          file: popup.title,
          text: t("meetingPopup.failed.text"),
          actions: [{ label: t("meetingPopup.close"), run: dismiss }],
          close: dismiss,
        };
      case "call_found": {
        const decline = () => commands.declineMeetingCall();
        return {
          icon: Users,
          tile: "red",
          title: t("meetingPopup.call.title"),
          file: t("meetingPopup.call.app", { app: popup.title }),
          actions: [
            { label: t("meetingPopup.call.decline"), run: decline },
            {
              label: t("meetingPopup.call.record"),
              run: () => commands.acceptMeetingCall(),
              primary: true,
            },
          ],
          close: decline,
        };
      }
    }
  })();

  const answeredRef = useRef(false);
  const perform = async (run: Action["run"]) => {
    if (busy || answeredRef.current) return;
    setBusy(true);
    setNote(null);
    const result = await run().catch((error: unknown) => ({
      status: "error" as const,
      error: String(error),
    }));
    setBusy(false);
    // A question takes one answer: Escape right after "Upload" is not a "no".
    const question = popup.kind === "ask_upload" || popup.kind === "call_found";
    if (question && result?.status !== "error") answeredRef.current = true;
    if (result?.status === "error")
      setNote({
        text: t("meetingPopup.actionFailed", { error: result.error }),
        error: true,
      });
  };

  // The panel takes the focus, not a button: the window appears unasked, and a
  // key meant for another app must not upload the meeting.
  useEffect(() => panelRef.current?.focus(), []);

  // On the window: the focus may be outside the panel.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") void perform(view.close);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  });

  // The window is as large as the panel with the margin for its shadow.
  useLayoutEffect(() => {
    const panel = panelRef.current?.parentElement;
    if (!panel) return;
    const fit = () => {
      const { width, height } = panel.getBoundingClientRect();
      getCurrentWindow()
        .setSize(new LogicalSize(Math.ceil(width), Math.ceil(height)))
        .catch((error) => console.warn("Failed to fit the window:", error));
    };
    const observer = new ResizeObserver(fit);
    observer.observe(panel);
    return () => observer.disconnect();
  }, []);

  const Icon = view.icon;
  const [top, bottom] = TILES[view.tile];

  return (
    <div className="meeting-popup-frame">
      <section
        ref={panelRef}
        role="dialog"
        aria-labelledby="meeting-popup-title"
        aria-describedby={
          view.text ? "meeting-popup-text" : "meeting-popup-file"
        }
        tabIndex={-1}
        className="meeting-popup cursor-default select-none text-sm leading-[1.45] text-text outline-none"
      >
        <div className="flex items-center gap-3">
          <span
            className="grid h-9 w-9 shrink-0 place-items-center rounded-[10px] text-white shadow-[inset_0_0_0_0.5px_#ffffff59,0_1px_2px_#0000003d]"
            style={{ backgroundImage: `linear-gradient(${top}, ${bottom})` }}
          >
            <Icon width={20} height={20} strokeWidth={2.25} aria-hidden />
          </span>
          <div className="min-w-0 flex-1">
            <h1
              id="meeting-popup-title"
              className="text-[15px] font-semibold leading-[1.35]"
            >
              {view.title}
            </h1>
            {view.file && (
              <div
                id="meeting-popup-file"
                className="mt-0.5 text-xs text-text/60 [overflow-wrap:anywhere]"
                title={view.file}
              >
                {view.file}
              </div>
            )}
          </div>
        </div>
        {view.text && (
          <p id="meeting-popup-text" className="mt-3">
            {view.text}
          </p>
        )}
        {popup.detail && (
          <p className="mt-1.5 text-xs text-text/60 [overflow-wrap:anywhere]">
            {popup.detail}
          </p>
        )}
        <div role="status">
          {note && (
            <p
              className={`mt-1.5 text-xs [overflow-wrap:anywhere] ${note.error ? "text-error" : "text-text/60"}`}
            >
              {note.text}
            </p>
          )}
        </div>
        <div className="meeting-popup-actions">
          {view.actions.map((action) => (
            <Button
              key={action.label}
              variant={action.primary ? "primary" : "secondary"}
              disabled={busy}
              onClick={() => perform(action.run)}
            >
              {action.label}
            </Button>
          ))}
        </div>
      </section>
    </div>
  );
};

const MeetingPopup: React.FC = () => {
  const [popup, setPopup] = useState<MeetingPopupState | null>(null);

  useEffect(() => {
    let fromEvent = false;
    const unlisten = events.meetingStatus.listen(({ payload }) => {
      fromEvent = true;
      setPopup(payload.popup);
    });
    commands
      .getMeetingStatus()
      .then((status) => {
        if (!fromEvent) setPopup(status.popup);
      })
      .catch((error) => console.warn("Failed to read the meeting:", error));
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  // The language may have changed since the previous window.
  const kind = popup?.kind;
  useEffect(() => {
    if (kind) void syncLanguageFromSettings();
  }, [kind]);

  if (!popup) return null;
  // A new window starts afresh: no note or pressed button from the last one.
  return (
    <PopupCard
      key={`${popup.kind}:${popup.title}:${popup.lost ?? ""}`}
      popup={popup}
    />
  );
};

export default MeetingPopup;
