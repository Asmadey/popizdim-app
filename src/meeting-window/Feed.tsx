import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { MeetingLine, MeetingResumed } from "@/bindings";
import { clock, sameDay, timeOf, whenOf } from "@/components/meetings/format";
import { MeetingIcon } from "@/components/meetings/MeetingIcon";
import { useModelStore } from "@/stores/modelStore";
import {
  isRecording,
  ME,
  OTHER,
  renameSpeaker,
  speakerName,
  useMeetingWindow,
} from "./store";

const LIVE_MODEL = "gigaam-v4";
const NAME_LIMIT = 40;
/** Closer to the end than this counts as being there. */
const END_PX = 24;
const COLORS = [
  "#7fa650",
  "#d9925b",
  "#a07fd6",
  "#d6739b",
  "#4fb0a5",
  "#bfa03c",
];

const colorOf = (speaker: string): string | undefined => {
  if (speaker === ME) return "#5b9fe0";
  const number = Number(speaker);
  return number >= 1 ? COLORS[(number - 1) % COLORS.length] : undefined;
};

const NameField: React.FC<{
  name: string;
  onDone: (name: string | null) => void;
}> = ({ name, onDone }) => {
  const { t } = useTranslation();
  const [value, setValue] = useState(name);
  const ref = useRef<HTMLInputElement>(null);
  const doneRef = useRef(false);
  useEffect(() => ref.current?.select(), []);
  const finish = (keep: boolean) => {
    if (doneRef.current) return;
    doneRef.current = true;
    onDone(keep ? value.trim() : null);
  };
  return (
    <input
      ref={ref}
      autoFocus
      className="who"
      value={value}
      maxLength={NAME_LIMIT}
      aria-label={t("meetingWindow.speakerName")}
      onChange={(event) => setValue(event.target.value)}
      onBlur={() => finish(true)}
      onKeyDown={(event) => {
        if (event.nativeEvent.isComposing) return;
        if (event.key === "Enter") finish(true);
        if (event.key === "Escape") {
          event.stopPropagation();
          finish(false);
        }
      }}
    />
  );
};

interface SayProps {
  line: MeetingLine;
  /** Empty when the previous line has already said who speaks. */
  from: string;
  /** The speaker's name for the person. */
  name: string;
  draft?: boolean;
}

/** A dot in the speaker's color, the name and the time; the words below. */
const Say: React.FC<SayProps> = React.memo(({ line, from, name, draft }) => {
  const { t } = useTranslation();
  const [renaming, setRenaming] = useState(false);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const time = clock(line.start_ms / 1000);
  const known = from !== ME && from !== OTHER;
  return (
    <div className={`say ${from ? "first" : ""} ${draft ? "draft" : ""}`}>
      {from && (
        <div className="from">
          <i
            aria-hidden="true"
            className={colorOf(from) ? "" : "unknown"}
            style={{ background: colorOf(from) }}
          />
          {renaming ? (
            <NameField
              name={name}
              onDone={(next) => {
                setRenaming(false);
                requestAnimationFrame(() => {
                  // Leaving the field for another one must not pull it back.
                  if (document.activeElement === document.body)
                    buttonRef.current?.focus({ preventScroll: true });
                });
                if (next) void renameSpeaker(from, next);
              }}
            />
          ) : known ? (
            <button
              ref={buttonRef}
              type="button"
              className="who"
              title={t("meetingWindow.rename")}
              onClick={() => setRenaming(true)}
            >
              {name}
            </button>
          ) : (
            <span className="who">{name}</span>
          )}
          <time>{time}</time>
        </div>
      )}
      <p title={from ? undefined : time}>{line.text}</p>
    </div>
  );
});
Say.displayName = "Say";

const LiveModelOffer: React.FC = () => {
  const { t } = useTranslation();
  const { models, initialize, downloadModel, downloadingModels } =
    useModelStore();
  const progress = useModelStore((state) => state.downloadProgress);
  const [failed, setFailed] = useState(false);
  useEffect(() => void initialize(), [initialize]);

  const model = models.find((each) => each.id.includes(LIVE_MODEL));
  const loading = !!model && model.id in downloadingModels;
  const done = model?.is_downloaded && !loading;
  return (
    <div className="state" role="status">
      <p>
        {done
          ? t("meetingWindow.live.modelReady")
          : t("meetingWindow.live.noModel")}
      </p>
      {model && !done && (
        <button
          type="button"
          className="btn sm"
          disabled={loading}
          onClick={async () => {
            setFailed(false);
            setFailed(!(await downloadModel(model.id)));
          }}
        >
          {loading
            ? t("meetingWindow.live.downloading", {
                percent: Math.round(progress[model.id]?.percentage ?? 0),
              })
            : t("meetingWindow.live.download")}
        </button>
      )}
      {failed && <p>{t("meetingWindow.live.downloadFailed")}</p>}
    </div>
  );
};

export const Feed: React.FC = () => {
  const { t } = useTranslation();
  const meeting = useMeetingWindow((state) => state.meeting);
  const draft = useMeetingWindow((state) => state.draft);
  const live = useMeetingWindow((state) => state.live);
  const pinned = useMeetingWindow((state) => state.pinned);
  const shown = useMeetingWindow((state) => state.tab === "feed");
  const recording = useMeetingWindow(isRecording);
  const ref = useRef<HTMLDivElement>(null);
  const topRef = useRef(0);

  const lines = meeting?.lines ?? [];
  const speakers = meeting?.speakers ?? {};

  const toEnd = () => {
    const feed = ref.current;
    if (!feed || !useMeetingWindow.getState().pinned) return;
    feed.scrollTop = feed.scrollHeight;
    // Right away: a scroll up may come before the event of this one.
    topRef.current = feed.scrollTop;
  };
  // The end stays in view as the text and the panels under it grow.
  useLayoutEffect(toEnd);
  useEffect(() => {
    const feed = ref.current;
    if (!feed) return;
    const observer = new ResizeObserver(toEnd);
    observer.observe(feed);
    const dock = document.getElementById("ask");
    if (dock) observer.observe(dock);
    return () => observer.disconnect();
  }, []);

  // Only a scroll up releases the end; growing text does not.
  const onScroll = () => {
    const feed = ref.current;
    if (!feed) return;
    const left = feed.scrollHeight - feed.scrollTop - feed.clientHeight;
    if (left < END_PX) {
      if (!pinned) useMeetingWindow.setState({ pinned: true });
    } else if (feed.scrollTop < topRef.current - 1 && pinned)
      useMeetingWindow.setState({ pinned: false });
    topRef.current = feed.scrollTop;
  };

  const startedAt = meeting ? new Date(meeting.item.started_at) : new Date();
  const mark = (resumed: MeetingResumed) => {
    const at = new Date(resumed.at);
    return (
      <p key={`mark-${resumed.at_ms}`} className="mark">
        {sameDay(at, startedAt)
          ? t("meetingWindow.resumedAt", { time: timeOf(at) })
          : t("meetingWindow.resumed", { when: whenOf(at) })}
      </p>
    );
  };

  const rows: React.ReactNode[] = [];
  const marks = [...(meeting?.resumed ?? [])].sort((a, b) => a.at_ms - b.at_ms);
  let before = "";
  for (const line of lines) {
    while (marks.length && marks[0].at_ms <= line.start_ms) {
      rows.push(mark(marks.shift()!));
      before = "";
    }
    rows.push(
      <Say
        key={`${line.start_ms}-${line.speaker === ME ? ME : ""}`}
        line={line}
        from={line.speaker === before ? "" : line.speaker}
        name={speakerName(line.speaker, speakers)}
      />,
    );
    before = line.speaker;
  }
  if (marks.length) {
    rows.push(...marks.map(mark));
    before = "";
  }
  if (recording && draft?.text) {
    // Which of the others speaks turns out a moment later.
    const same = !!before && (before === ME) === (draft.speaker === ME);
    rows.push(
      <Say
        key="draft"
        line={draft}
        from={same ? "" : draft.speaker}
        name={speakerName(draft.speaker, speakers)}
        draft
      />,
    );
  }

  const item = meeting?.item;
  const quiet =
    item?.state === "recording" && live !== "no_model" && live !== "failed";
  return (
    <>
      <div
        ref={ref}
        className="scroll"
        id="feed"
        role="tabpanel"
        aria-labelledby="tab-feed"
        tabIndex={0}
        hidden={!shown}
        onScroll={onScroll}
      >
        {item?.state === "failed" && (
          <p className="none">
            {t("meetingWindow.processingFailed", { error: item.error ?? "" })}
          </p>
        )}
        {rows}
        {recording && live === "no_model" && <LiveModelOffer />}
        {recording && live === "failed" && (
          <p className="none" role="status">
            {t("meetingWindow.live.failed")}
          </p>
        )}
        {!rows.length && item && quiet && (
          <p className="none">
            {live === "loading"
              ? t("meetingWindow.live.loading")
              : t("meetingWindow.live.listening")}
          </p>
        )}
        {!rows.length && item?.state === "ready" && (
          <p className="none">{t("meetingWindow.silent")}</p>
        )}
      </div>
      {shown && recording && !pinned && (
        <button
          type="button"
          className="btn float"
          onClick={() => {
            useMeetingWindow.setState({ pinned: true });
            ref.current?.focus();
          }}
        >
          <MeetingIcon name="end" />
          {t("meetingWindow.toEnd")}
        </button>
      )}
    </>
  );
};
