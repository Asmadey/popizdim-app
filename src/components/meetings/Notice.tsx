import React, { useEffect, useState } from "react";
import { create } from "zustand";
import i18n from "@/i18n";

interface NoticeOptions {
  action?: { label: string; run: () => void };
  /** Goes away as fast as a notice without a button: there is another way. */
  brief?: boolean;
  /** Called once the notice has left without its button being pressed. */
  onGone?: () => void;
}
interface Notice extends NoticeOptions {
  key: number;
  text: string;
}

const useNotice = create<{ notice: Notice | null }>(() => ({ notice: null }));
let count = 0;

/** A short remark at the bottom of the window. A new one replaces the old. */
export const notify = (text: string, options: NoticeOptions = {}): void => {
  useNotice.getState().notice?.onGone?.();
  useNotice.setState({ notice: { ...options, key: ++count, text } });
};

export const notifyError = (error: string): void =>
  notify(i18n.t("meetingPopup.actionFailed", { error }), {
    // Long enough to read a sentence nobody expected.
    brief: true,
  });

const FADE_MS = 300;

const NoticeView: React.FC<{ notice: Notice }> = ({ notice }) => {
  const { text, action, brief } = notice;
  const [held, setHeld] = useState(false);
  const [leaving, setLeaving] = useState(false);

  // About a second, more for longer texts. Only what has no other way back
  // stays for five. The pointer holds it.
  useEffect(() => {
    if (held) return setLeaving(false);
    const stay =
      action && !brief
        ? 5000
        : Math.max(1000, Math.min(5000, text.length * 35));
    const fade = window.setTimeout(() => setLeaving(true), stay);
    const end = window.setTimeout(() => {
      if (useNotice.getState().notice !== notice) return;
      useNotice.setState({ notice: null });
      notice.onGone?.();
    }, stay + FADE_MS);
    return () => {
      window.clearTimeout(fade);
      window.clearTimeout(end);
    };
  }, [notice, held, action, brief, text]);

  return (
    <div
      className={`toast ${leaving ? "gone" : ""}`}
      onMouseEnter={() => setHeld(true)}
      onMouseLeave={() => setHeld(false)}
    >
      <span>{text}</span>
      {action && (
        <button
          type="button"
          onClick={() => {
            useNotice.setState({ notice: null });
            action.run();
          }}
        >
          {action.label}
        </button>
      )}
    </div>
  );
};

/** The place where `notify` shows its text; one per webview. */
export const Notices: React.FC = () => {
  const notice = useNotice((state) => state.notice);
  return (
    <div className="meet-ui" role="status">
      {notice && <NoticeView key={notice.key} notice={notice} />}
    </div>
  );
};
