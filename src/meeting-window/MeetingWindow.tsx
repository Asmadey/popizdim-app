import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { copyToClipboard } from "@/components/settings/history/clipboard";
import { attempt } from "@/components/meetings/actions";
import { clock, nameOf, whenOf } from "@/components/meetings/format";
import { MeetingIcon } from "@/components/meetings/MeetingIcon";
import { MenuButton, MenuItem } from "@/components/meetings/Menu";
import { Notices, notify } from "@/components/meetings/Notice";
import { Tabs } from "@/components/meetings/Tabs";
import { commands } from "@/bindings";
import { Chat } from "./Chat";
import { CloudButtons } from "./CloudButtons";
import { Feed } from "./Feed";
import { ModelButton } from "./ModelButton";
import { Notes } from "./Notes";
import { PlaceMenu } from "./PlaceMenu";
import { RecordButton } from "./RecordButton";
import {
  changeTitle,
  deleteThisMeeting,
  elapsedMs,
  flushEdits,
  getEditor,
  isRecording,
  notesAreOffered,
  openSettings,
  recordingLevel,
  resumeRecording,
  stopRecording,
  stopWriting,
  useMeetingWindow,
  writeNotes,
  type Tab,
} from "./store";
import { summaryOf } from "./summary";

const Timer: React.FC = () => {
  const recording = useMeetingWindow(isRecording);
  const [, redraw] = useState(0);
  useEffect(() => {
    if (!recording) return;
    const timer = window.setInterval(() => redraw((n) => n + 1), 250);
    return () => window.clearInterval(timer);
  }, [recording]);
  // Read on every tick; the clock itself is not a part of the state.
  return (
    <span className="timer">
      {clock(elapsedMs(useMeetingWindow.getState()) / 1000)}
    </span>
  );
};

const ActionsMenu: React.FC = () => {
  const { t } = useTranslation();
  const item = useMeetingWindow((state) => state.meeting?.item);
  const writing = useMeetingWindow((state) => state.writing);
  const hasModelNotes = useMeetingWindow((state) => state.hasModelNotes);
  if (!item) return null;
  const busy = item.state === "recording" || writing;
  const copyMarkdown = async () => {
    const title =
      useMeetingWindow.getState().title.trim() || t("meetingWindow.untitled");
    const copied = await copyToClipboard(
      `# ${title}\n\n${getEditor()?.markdown() ?? ""}\n`,
    );
    notify(
      t(
        copied
          ? "meetingWindow.menu.notesCopied"
          : "meetingWindow.menu.copyFailed",
      ),
    );
  };
  return (
    <MenuButton
      className="icon dots"
      label={t("meetingWindow.menu.label")}
      title={t("meetingWindow.menu.label")}
      menu={(close) => {
        const run = (act: () => unknown) => () => {
          close();
          void act();
        };
        return (
          <>
            {hasModelNotes && (
              <MenuItem
                label={t("meetingWindow.menu.again")}
                disabled={busy}
                onClick={run(writeNotes)}
              />
            )}
            <MenuItem
              label={t("meetingWindow.menu.markdown")}
              onClick={run(copyMarkdown)}
            />
            <MenuItem
              label={t("meetingWindow.menu.finder")}
              onClick={run(async () => {
                await flushEdits();
                await attempt(commands.revealMeeting(item.id));
              })}
            />
            <hr />
            <MenuItem
              className="danger"
              label={t("meetingWindow.menu.delete")}
              disabled={busy}
              onClick={run(deleteThisMeeting)}
            />
          </>
        );
      }}
    >
      <MeetingIcon name="more" />
    </MenuButton>
  );
};

const Title: React.FC<{ onEnter: () => void }> = ({ onEnter }) => {
  const { t } = useTranslation();
  const title = useMeetingWindow((state) => state.title);
  const ref = useRef<HTMLTextAreaElement>(null);
  // As tall as its text, also when the window becomes narrower.
  useLayoutEffect(() => {
    const field = ref.current;
    if (!field) return;
    const fit = () => {
      field.style.height = "auto";
      field.style.height = `${field.scrollHeight}px`;
    };
    fit();
    window.addEventListener("resize", fit);
    void document.fonts?.ready.then(fit);
    return () => window.removeEventListener("resize", fit);
  }, [title]);
  return (
    <textarea
      ref={ref}
      id="title"
      rows={1}
      value={title}
      placeholder={t("meetingWindow.untitled")}
      aria-label={t("meetingWindow.titleLabel")}
      spellCheck={false}
      onChange={(event) => changeTitle(event.target.value)}
      onKeyDown={(event) => {
        if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
        event.preventDefault();
        onEnter();
      }}
    />
  );
};

const ProblemCard: React.FC = () => {
  const { t } = useTranslation();
  const problem = useMeetingWindow((state) => state.problem);
  const recording = useMeetingWindow(isRecording);
  const settings = useMeetingWindow((state) => state.settings);
  const ref = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!problem) return;
    ref.current?.scrollIntoView({ block: "nearest" });
    ref.current?.querySelector("button")?.focus({ preventScroll: true });
  }, [problem]);
  if (!problem || recording || !settings) return null;
  const { provider } = summaryOf(settings);
  const texts = {
    key: [
      t("meetingWindow.key.title", { provider }),
      t("meetingWindow.key.text"),
    ],
    model: [t("meetingWindow.model.choose"), t("meetingWindow.model.text")],
    fail: [t("meetingWindow.failed.title"), t("meetingWindow.failed.text")],
  }[problem];
  return (
    <section ref={ref} className="card">
      <h2>{texts[0]}</h2>
      <p>{texts[1]}</p>
      <div className="row">
        {problem === "key" ? (
          <button type="button" className="btn primary" onClick={openSettings}>
            {t("meetingWindow.key.open")}
          </button>
        ) : (
          <>
            {problem === "fail" && (
              <button
                type="button"
                className="btn primary"
                onClick={() => writeNotes()}
              >
                {t("meetingWindow.failed.retry")}
              </button>
            )}
            <ModelButton className="btn" />
          </>
        )}
      </div>
    </section>
  );
};

/** What can't scroll itself passes the wheel to the text. */
const useWheelEverywhere = (
  windowRef: React.RefObject<HTMLElement>,
  tab: Tab,
) =>
  useEffect(() => {
    const root = windowRef.current;
    if (!root) return;
    const onWheel = (event: WheelEvent) => {
      if (event.ctrlKey || !event.deltaY) return;
      let node = event.target as HTMLElement | null;
      for (; node && node !== root; node = node.parentElement) {
        const scrolls =
          /auto|scroll/.test(getComputedStyle(node).overflowY) &&
          node.scrollHeight > node.clientHeight + 1;
        if (!scrolls) continue;
        const room =
          event.deltaY < 0
            ? node.scrollTop > 0
            : node.scrollTop + node.clientHeight < node.scrollHeight - 1;
        if (room || node.id === "notes" || node.id === "feed") return;
      }
      const text = document.getElementById(tab);
      if (text) text.scrollTop += event.deltaY * (event.deltaMode ? 16 : 1);
      event.preventDefault();
    };
    root.addEventListener("wheel", onWheel, { passive: false });
    return () => root.removeEventListener("wheel", onWheel);
  }, [windowRef, tab]);

const MeetingWindow: React.FC = () => {
  const { t, i18n } = useTranslation();
  const item = useMeetingWindow((state) => state.meeting?.item);
  const gone = useMeetingWindow((state) => state.gone);
  const tab = useMeetingWindow((state) => state.tab);
  const saved = useMeetingWindow((state) => state.saved);
  const writing = useMeetingWindow((state) => state.writing);
  const hasModelNotes = useMeetingWindow((state) => state.hasModelNotes);
  const anyRecording = useMeetingWindow((state) => state.anyRecording);
  const offer = useMeetingWindow(notesAreOffered);
  const recording = item?.state === "recording";

  const windowRef = useRef<HTMLElement>(null);
  const createRef = useRef<HTMLButtonElement>(null);
  const notesRef = useRef<HTMLDivElement>(null);
  // The word stays while it fades away.
  const [everSaved, setEverSaved] = useState(false);
  useEffect(() => {
    if (saved) setEverSaved(true);
  }, [saved]);
  const [focusCreate, setFocusCreate] = useState(false);
  useWheelEverywhere(windowRef, tab);

  const setTab = (next: Tab) =>
    useMeetingWindow.setState({ tab: next, pinned: true });

  // The system shows it in the Window menu and in Mission Control.
  useEffect(() => {
    if (item) document.title = nameOf(item);
  }, [item, i18n.language]);

  useEffect(() => {
    if (!focusCreate || !createRef.current) return;
    createRef.current.focus({ preventScroll: true });
    setFocusCreate(false);
  }, [focusCreate, offer]);

  useLayoutEffect(() => {
    if (notesRef.current) notesRef.current.scrollTop = 0;
  }, [item?.id]);

  const other = anyRecording && !recording;
  return (
    <main
      ref={windowRef}
      className={`meet-ui window ${offer ? "offer" : ""} ${gone ? "gone" : ""}`}
      aria-label={t("meetingWindow.label")}
    >
      <div className="titlebar" data-tauri-drag-region dir="ltr">
        {item && !gone && (
          <>
            <div className="cloud">
              <CloudButtons />
            </div>
            <ActionsMenu />
          </>
        )}
      </div>
      {gone && <p className="lost">{t("meetingWindow.gone")}</p>}
      <div
        className="body"
        hidden={!item || gone}
        aria-busy={item?.state === "processing"}
      >
        <header>
          <Title
            onEnter={() => {
              setTab("notes");
              requestAnimationFrame(() => getEditor()?.focus());
            }}
          />
          <div className="meta">
            {item && <span>{whenOf(new Date(item.started_at))}</span>}
            <PlaceMenu />
            {item?.state === "processing" && (
              <span className="tidy">
                <span className="spin" />
                {t("meetingWindow.processing")}
              </span>
            )}
            <span className={`saved ${saved ? "on" : ""}`} role="status">
              {everSaved && t("meetingWindow.saved")}
            </span>
          </div>
          <div className="tools">
            <Tabs
              label={t("meetingWindow.show")}
              tabs={[
                {
                  id: "notes",
                  label: t("meetingWindow.notes"),
                  panel: "notes",
                },
                {
                  id: "feed",
                  label: t("meetingWindow.transcript"),
                  panel: "feed",
                },
              ]}
              selected={tab}
              onSelect={setTab}
            />
            <div className="rec">
              <Timer />
              <RecordButton
                recording={recording}
                disabled={writing || other}
                label={t(
                  recording
                    ? "meetingWindow.stop"
                    : other
                      ? "meetingWindow.otherRecording"
                      : "meetingWindow.resume",
                )}
                levelRef={recordingLevel}
                onClick={async () => {
                  if (!recording) return resumeRecording();
                  setFocusCreate(await stopRecording());
                }}
              />
            </div>
          </div>
        </header>
        <div className="content">
          <div
            ref={notesRef}
            className="scroll"
            id="notes"
            role="tabpanel"
            aria-labelledby="tab-notes"
            hidden={tab !== "notes"}
          >
            <Notes />
            <ProblemCard />
          </div>
          <Feed />
          {writing && (
            <div className="writing" role="status">
              <span className="spin" />
              {t("meetingWindow.writing")}
              <button type="button" className="btn sm" onClick={stopWriting}>
                {t("meetingWindow.halt")}
              </button>
            </div>
          )}
          <div className="create">
            {offer && (
              <button
                ref={createRef}
                type="button"
                className="btn primary"
                onClick={() => writeNotes()}
              >
                <MeetingIcon name="spark" />
                <span>
                  {t(
                    hasModelNotes
                      ? "meetingWindow.update"
                      : "meetingWindow.create",
                  )}
                </span>
              </button>
            )}
          </div>
        </div>
        <Chat windowRef={windowRef} />
      </div>
      <Notices />
    </main>
  );
};

export default MeetingWindow;
