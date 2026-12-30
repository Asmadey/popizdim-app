import React, { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { createEditor } from "./editor";
import { connectEditor, notesChanged, useMeetingWindow } from "./store";

/** The notes. React only gives the place: the editor owns everything in it. */
export const Notes: React.FC = () => {
  const { t } = useTranslation();
  const ref = useRef<HTMLDivElement>(null);
  const writing = useMeetingWindow((state) => state.writing);

  useEffect(() => {
    if (!ref.current) return;
    const editor = createEditor(ref.current, notesChanged);
    connectEditor(editor);
    return () => {
      connectEditor(null);
      editor.destroy();
    };
  }, []);

  // While the model writes, the end stays in view until the owner scrolls.
  useEffect(() => {
    const area = ref.current?.parentElement;
    if (!writing || !area || !ref.current) return;
    let stick = true;
    const release = () => {
      stick = false;
    };
    const observer = new MutationObserver(() => {
      if (stick) area.scrollTop = area.scrollHeight;
    });
    observer.observe(ref.current, { childList: true, subtree: true });
    area.addEventListener("wheel", release, { passive: true });
    area.addEventListener("touchmove", release, { passive: true });
    return () => {
      observer.disconnect();
      area.removeEventListener("wheel", release);
      area.removeEventListener("touchmove", release);
    };
  }, [writing]);

  return (
    <div
      ref={ref}
      id="editor"
      className="doc"
      role="textbox"
      aria-multiline="true"
      aria-label={t("meetingWindow.notes")}
      aria-readonly={writing}
      contentEditable
      suppressContentEditableWarning
      data-placeholder={t("meetingWindow.notesPlaceholder")}
    />
  );
};
