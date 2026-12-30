import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands, events } from "@/bindings";
import { copyToClipboard } from "@/components/settings/history/clipboard";
import { attempt } from "@/components/meetings/actions";
import { clock } from "@/components/meetings/format";
import { IconButton, MeetingIcon } from "@/components/meetings/MeetingIcon";
import { notify } from "@/components/meetings/Notice";
import { boldParts, parseMarkdown } from "./markdown";
import { ModelButton } from "./ModelButton";
import {
  ask,
  closeChat,
  insertIntoNotes,
  isRecording,
  newChat,
  openChat,
  openSettings,
  retryQuestion,
  stopAnswer,
  useMeetingWindow,
} from "./store";
import { summaryOf } from "./summary";

const FIELD_MAX_PX = 120;
const NEAR_END_PX = 80;
const WAVE_BARS = 40;
const WAVE_MS = 90;
const WAVE_CALM_MS = 500;
const WAVE_SILENT = 0.12;

const calm = () =>
  window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** The model's text: headings, lists and bold; all the rest as it is. */
const Doc: React.FC<{ text: string; streaming?: boolean }> = React.memo(
  ({ text, streaming }) => (
    <div className="doc">
      {parseMarkdown(text).map((block, i) => (
        <div key={i} data-t={block.kind} data-l={block.level || undefined}>
          {boldParts(block.text).map((part, j) => {
            const shown = streaming
              ? part.split(/(?<= )/).map((word, k) => (
                  <span key={k} className="new">
                    {word}
                  </span>
                ))
              : part;
            return j % 2 ? (
              <b key={j}>{shown}</b>
            ) : (
              <React.Fragment key={j}>{shown}</React.Fragment>
            );
          })}
        </div>
      ))}
    </div>
  ),
);
Doc.displayName = "Doc";

const Known: React.FC<{ ms: number | null }> = ({ ms }) => {
  const { t } = useTranslation();
  if (ms === null) return null;
  return (
    <small>{t("meetingWindow.chat.known", { time: clock(ms / 1000) })}</small>
  );
};

const Messages: React.FC<{
  needsKey: boolean;
  provider: string;
  /** Gives the focus to the field: the pressed button goes away. */
  onAsked: () => void;
}> = ({ needsKey, provider, onAsked }) => {
  const { t } = useTranslation();
  const chat = useMeetingWindow((state) => state.meeting?.chat);
  const answer = useMeetingWindow((state) => state.answer);
  const unanswered = useMeetingWindow((state) => state.unanswered);
  const ref = useRef<HTMLDivElement>(null);
  const stickRef = useRef(true);

  const count = (chat?.length ?? 0) + (answer ? 1 : 0);
  const mine = !!answer || !!chat?.[count - 1]?.mine;
  useLayoutEffect(() => {
    if (mine) stickRef.current = true;
  }, [count, mine]);
  useLayoutEffect(() => {
    if (stickRef.current && ref.current)
      ref.current.scrollTop = ref.current.scrollHeight;
  }, [count, answer, unanswered, needsKey]);

  const onScroll = () => {
    const box = ref.current;
    if (!box) return;
    stickRef.current =
      box.scrollHeight - box.scrollTop - box.clientHeight < NEAR_END_PX;
  };

  const copy = async (text: string) =>
    notify(
      t(
        (await copyToClipboard(text))
          ? "meetingWindow.chat.copied"
          : "meetingWindow.menu.copyFailed",
      ),
    );

  const quick = [
    t("meetingWindow.chat.quickLetter"),
    t("meetingWindow.chat.quickTasks"),
    t("meetingWindow.chat.quickDetails"),
  ];

  return (
    <div
      ref={ref}
      className="chat"
      tabIndex={0}
      role="log"
      aria-label={t("meetingWindow.chat.log")}
      onScroll={onScroll}
    >
      {chat?.map((message, i) =>
        message.mine ? (
          <div key={i} className="mine">
            {message.text}
          </div>
        ) : (
          <div key={i} className="reply">
            <Known ms={message.known_ms ?? chat[i - 1]?.known_ms ?? null} />
            <Doc text={message.text} />
            <div className="row">
              <button
                type="button"
                className="btn sm"
                onClick={() => copy(message.text)}
              >
                {t("meetingWindow.chat.copy")}
              </button>
              <button
                type="button"
                className="btn sm"
                onClick={() => insertIntoNotes(message.text)}
              >
                {t("meetingWindow.chat.insert")}
              </button>
            </div>
          </div>
        ),
      )}
      {answer && (
        <>
          <div className="mine">{answer.question}</div>
          <div className="reply">
            {answer.text ? (
              <>
                <Known ms={answer.knownMs} />
                <Doc text={answer.text} streaming />
              </>
            ) : (
              <div className="think">
                <span className="spin" />
                {t("meetingWindow.chat.thinking")}
              </div>
            )}
          </div>
        </>
      )}
      {unanswered && !answer && (
        <>
          <div className="mine">{unanswered}</div>
          <div className="reply">
            <p>{t("meetingWindow.chat.failed")}</p>
            <button
              type="button"
              className="btn sm"
              onClick={() => {
                void retryQuestion();
                onAsked();
              }}
            >
              {t("meetingWindow.failed.retry")}
            </button>
          </div>
        </>
      )}
      {needsKey ? (
        <div className="card">
          <h2>{t("meetingWindow.key.title", { provider })}</h2>
          <p>{t("meetingWindow.key.chat")}</p>
          <button type="button" className="btn primary" onClick={openSettings}>
            {t("meetingWindow.key.open")}
          </button>
        </div>
      ) : (
        !count &&
        !answer &&
        !unanswered &&
        quick.map((question) => (
          <button
            key={question}
            type="button"
            className="quick"
            onClick={() => {
              void ask(question);
              onAsked();
            }}
          >
            <MeetingIcon name="spark" />
            <span>{question}</span>
          </button>
        ))
      )}
    </div>
  );
};

/** The last few seconds of the voice, newest on the right. */
const Wave: React.FC = () => {
  const ref = useRef<HTMLDivElement>(null);
  const [from] = useState(() => performance.now());
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const levels: number[] = Array(WAVE_BARS).fill(WAVE_SILENT);
    let peak = 0;
    const unlisten = events.meetingQuestionLevel.listen(({ payload }) => {
      peak = Math.max(peak, payload.level);
    });
    const timer = window.setInterval(
      () => {
        levels.shift();
        levels.push(Math.min(1, Math.max(WAVE_SILENT, peak)));
        peak = 0;
        [...(ref.current?.children ?? [])].forEach((bar, i) => {
          (bar as HTMLElement).style.transform = `scaleY(${levels[i]})`;
        });
        setSeconds(Math.floor((performance.now() - from) / 1000));
      },
      calm() ? WAVE_CALM_MS : WAVE_MS,
    );
    return () => {
      window.clearInterval(timer);
      unlisten.then((fn) => fn());
    };
  }, [from]);
  return (
    <>
      <div ref={ref} className="wave" aria-hidden="true">
        {Array.from({ length: WAVE_BARS }, (_, i) => (
          <i key={i} />
        ))}
      </div>
      <span className="secs">{clock(seconds)}</span>
    </>
  );
};

type Voice = "off" | "listening" | "busy";

export const Chat: React.FC<{ windowRef: React.RefObject<HTMLElement> }> = ({
  windowRef,
}) => {
  const { t } = useTranslation();
  const id = useMeetingWindow((state) => state.meeting?.item.id);
  const open = useMeetingWindow((state) => state.chatOpen);
  const big = useMeetingWindow((state) => state.chatBig);
  const busy = useMeetingWindow((state) => !!state.answer);
  const hasChat = useMeetingWindow(
    (state) =>
      !!state.meeting?.chat.length || !!state.answer || !!state.unanswered,
  );
  const settings = useMeetingWindow((state) => state.settings);
  const recording = useMeetingWindow(isRecording);
  const [text, setText] = useState("");
  const [voice, setVoice] = useState<Voice>("off");
  const [unheard, setUnheard] = useState(false);
  const voiceRunRef = useRef(0);
  const askRef = useRef<HTMLElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const sendRef = useRef<HTMLButtonElement>(null);
  const wasVoiceRef = useRef(false);

  const summary = settings && summaryOf(settings);
  const needsKey = !!summary?.needsKey;

  // The text always scrolls clear of the field and the open chat.
  useEffect(() => {
    const panel = askRef.current;
    if (!panel) return;
    const observer = new ResizeObserver(() =>
      windowRef.current?.style.setProperty("--dock", `${panel.offsetHeight}px`),
    );
    observer.observe(panel);
    return () => observer.disconnect();
  }, [windowRef]);

  useLayoutEffect(() => {
    const field = inputRef.current;
    if (!field) return;
    field.style.height = "32px";
    if (text)
      field.style.height = `${Math.min(FIELD_MAX_PX, field.scrollHeight)}px`;
  }, [text, voice]);

  const focusField = () =>
    requestAnimationFrame(() =>
      inputRef.current?.focus({ preventScroll: true }),
    );

  const cancelVoice = () => {
    voiceRunRef.current++;
    setVoice("off");
    void commands.cancelMeetingQuestion().catch(console.warn);
  };

  // A question belongs to the meeting it was started in.
  useEffect(() => {
    setText("");
    setUnheard(false);
    return () => {
      if (wasVoiceRef.current) {
        voiceRunRef.current++;
        setVoice("off");
        void commands.cancelMeetingQuestion().catch(console.warn);
      }
    };
  }, [id]);

  useEffect(() => {
    if (voice === "listening") sendRef.current?.focus({ preventScroll: true });
    if (voice === "off" && wasVoiceRef.current) focusField();
    wasVoiceRef.current = voice !== "off";
  }, [voice]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      // An open menu takes Escape before it comes here.
      if (event.key !== "Escape") return;
      if (voice !== "off") cancelVoice();
      else if (open) {
        closeChat();
        (document.activeElement as HTMLElement | null)?.blur();
      }
    };
    const onMouseDown = (event: MouseEvent) => {
      const target = event.target as Element;
      if (!open || voice !== "off" || !windowRef.current?.contains(target))
        return;
      if (!askRef.current?.contains(target) && !target.closest(".toast"))
        closeChat();
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("mousedown", onMouseDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("mousedown", onMouseDown);
    };
  });

  const send = async (question: string) => {
    setUnheard(false);
    if (!question.trim() || busy) return;
    setText("");
    focusField();
    // A question that could not be asked goes back to the field.
    if (!(await ask(question))) setText((now) => now || question);
  };

  const listen = async () => {
    if (!id) return;
    openChat();
    setUnheard(false);
    const run = ++voiceRunRef.current;
    setVoice("listening");
    const started = await attempt(commands.startMeetingQuestion(id));
    if (!started && run === voiceRunRef.current) setVoice("off");
  };

  const sendVoice = async () => {
    const run = ++voiceRunRef.current;
    setVoice("busy");
    const heard = await attempt(commands.finishMeetingQuestion());
    if (run !== voiceRunRef.current) return;
    setVoice("off");
    if (!heard) return;
    if (!heard.data.trim()) return setUnheard(true);
    // What was being typed stays in the field.
    const typed = text;
    if (!(await ask(heard.data)))
      setText(typed ? `${typed} ${heard.data}` : heard.data);
  };

  const cloudVoice = (settings?.selected_model ?? "").startsWith("cloud/");
  const privacy = [
    summary?.local
      ? t("meetingWindow.chat.staysHere")
      : t("meetingWindow.chat.goesTo", { provider: summary?.provider ?? "" }),
    // Worth a line only when the voice leaves this Mac too.
    ...(cloudVoice ? [t("meetingWindow.chat.voiceCloud")] : []),
  ].join(" ");

  return (
    <section
      ref={askRef}
      id="ask"
      className={`ask ${open && big ? "big" : ""} ${open ? "open" : ""}`}
      aria-label={t("meetingWindow.chat.section")}
    >
      {open && (
        <div className="panel">
          <div className="chathead">
            <span>{t("meetingWindow.chat.title")}</span>
            {hasChat && (
              <IconButton
                icon="fresh"
                label={t("meetingWindow.chat.new")}
                onClick={() => {
                  newChat();
                  focusField();
                }}
              />
            )}
            <IconButton
              icon={big ? "small" : "big"}
              label={t(
                big
                  ? "meetingWindow.chat.smaller"
                  : "meetingWindow.chat.bigger",
              )}
              onClick={() => useMeetingWindow.setState({ chatBig: !big })}
            />
            <IconButton
              icon="down"
              label={t("meetingWindow.chat.collapse")}
              onClick={closeChat}
            />
          </div>
          <Messages
            needsKey={needsKey}
            provider={summary?.provider ?? ""}
            onAsked={focusField}
          />
        </div>
      )}
      <div className="field">
        {voice === "listening" ? (
          <>
            <Wave />
            <IconButton
              className="round"
              icon="x"
              label={t("meetingWindow.chat.cancel")}
              onClick={cancelVoice}
            />
            <IconButton
              ref={sendRef}
              className="round go"
              icon="up"
              label={t("meetingWindow.chat.send")}
              onClick={sendVoice}
            />
          </>
        ) : voice === "busy" ? (
          <>
            <span className="busy" role="status">
              {t("meetingWindow.chat.recognizing")}
            </span>
            <span className="spin" />
          </>
        ) : (
          <>
            <textarea
              ref={inputRef}
              rows={1}
              value={text}
              placeholder={t("meetingWindow.chat.ask")}
              aria-label={t("meetingWindow.chat.ask")}
              onFocus={() => openChat()}
              onChange={(event) => {
                setUnheard(false);
                setText(event.target.value);
              }}
              onKeyDown={(event) => {
                if (
                  event.key !== "Enter" ||
                  event.shiftKey ||
                  event.nativeEvent.isComposing
                )
                  return;
                event.preventDefault();
                void send(text);
              }}
            />
            <ModelButton />
            {busy ? (
              <IconButton
                className="round halt"
                label={t("meetingWindow.chat.halt")}
                onClick={() => {
                  void stopAnswer();
                  focusField();
                }}
              />
            ) : text.trim() ? (
              <IconButton
                className="round go"
                icon="up"
                label={t("meetingWindow.chat.send")}
                onClick={() => send(text)}
              />
            ) : (
              <IconButton
                className="round"
                icon="mic"
                label={t("meetingWindow.chat.voice")}
                onClick={listen}
              />
            )}
          </>
        )}
      </div>
      {open && summary && (
        <p className={`quiet ${unheard ? "warn" : ""}`}>
          {unheard
            ? t("meetingWindow.chat.unheard")
            : voice === "listening" && recording
              ? t("meetingWindow.chat.duringRecording")
              : privacy}
        </p>
      )}
    </section>
  );
};
