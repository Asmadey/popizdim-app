import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "@/bindings";
import { useSettingsStore } from "@/stores/settingsStore";
import { formatKeyCombination, getKeyName } from "@/lib/utils/keyboard";
import { Button } from "../../ui/Button";
import { Row, StatusLine } from "./rows";

export const MEETING_BINDING_ID = "meeting";

const MODIFIER_CODES =
  /^(Shift|Control|Alt|Meta|OS)(Left|Right)$|^(Fn|CapsLock)$/;

const ALIASES: Record<string, string> = {
  control: "ctrl",
  alt: "option",
  cmd: "command",
  meta: "command",
  super: "command",
};

/** "option_left+Space" and "space+alt" are the same keys for the person. */
const canonical = (binding: string): string =>
  binding
    .toLowerCase()
    .split("+")
    .map((part) => part.trim().replace(/_(left|right)$/, ""))
    .map((part) => ALIASES[part] ?? part)
    .sort()
    .join("+");

/**
 * Optional shortcut of the meeting recording. Unlike ShortcutInput it can be
 * empty, says whose keys a taken combination is, and needs a modifier: a bare
 * letter would start a recording during normal typing.
 */
export const MeetingShortcut: React.FC = () => {
  const { t } = useTranslation();
  const bindings = useSettingsStore((state) => state.settings?.bindings);
  const updateBinding = useSettingsStore((state) => state.updateBinding);
  const current = bindings?.[MEETING_BINDING_ID]?.current_binding ?? "";

  const [listening, setListening] = useState(false);
  const [combo, setCombo] = useState("");
  const [message, setMessage] = useState("");
  const [failed, setFailed] = useState(false);
  const buttonRef = useRef<HTMLButtonElement>(null);
  // Suspend, save and resume must reach the backend in this order.
  const queueRef = useRef<Promise<unknown>>(Promise.resolve());

  const say = (text: string, isError = false) => {
    setMessage(text);
    setFailed(isError);
  };

  const save = (binding: string) => {
    queueRef.current = queueRef.current.then(async () => {
      try {
        await updateBinding(MEETING_BINDING_ID, binding);
      } catch (error) {
        await useSettingsStore.getState().refreshSettings();
        const reason = error instanceof Error ? error.message : String(error);
        say(t("settings.meetings.shortcut.failed", { error: reason }), true);
      }
    });
  };

  const start = () => {
    if (listening) return;
    // WebKit does not focus a clicked button by itself.
    buttonRef.current?.focus();
    setCombo("");
    say(t("settings.meetings.shortcut.hint"));
    setListening(true);
  };

  useEffect(() => {
    if (!listening) return;

    const cancel = () => {
      say("");
      setListening(false);
    };

    const onKeyDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (event.code === "Escape") return cancel();

      const main = MODIFIER_CODES.test(event.code)
        ? ""
        : getKeyName(event, "macos");
      const pressed = [
        event.ctrlKey && "ctrl",
        event.altKey && "option",
        event.shiftKey && "shift",
        event.metaKey && "command",
        main,
      ]
        .filter(Boolean)
        .join("+");
      setCombo(pressed);
      if (!main) return;

      const functionKey = /^f\d+$/.test(main);
      if (!functionKey && !event.ctrlKey && !event.altKey && !event.metaKey) {
        setCombo("");
        say(t("settings.meetings.shortcut.needModifier"));
        return;
      }

      const owner = Object.entries(bindings ?? {}).find(
        ([id, binding]) =>
          id !== MEETING_BINDING_ID &&
          !!binding?.current_binding &&
          canonical(binding.current_binding) === canonical(pressed),
      );
      if (owner) {
        const [id, binding] = owner;
        setCombo("");
        say(
          t("settings.meetings.shortcut.taken", {
            shortcut: formatKeyCombination(pressed, "macos"),
            owner: t(
              `settings.general.shortcut.bindings.${id}.name`,
              binding?.name ?? id,
            ),
          }),
          true,
        );
        return;
      }

      say("");
      save(pressed);
      setListening(false);
    };

    const onKeyUp = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      setCombo("");
    };

    const onMouseDown = (event: MouseEvent) => {
      if (!buttonRef.current?.contains(event.target as Node)) cancel();
    };

    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("mousedown", onMouseDown, true);
    window.addEventListener("blur", cancel);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("mousedown", onMouseDown, true);
      window.removeEventListener("blur", cancel);
    };
  }, [listening, bindings, t]);

  // No shortcut may fire, or swallow the keys, while they are being recorded.
  useEffect(() => {
    if (!listening) return;
    queueRef.current = queueRef.current
      .then(() => commands.suspendAllBindings())
      .catch(console.error);
    return () => {
      queueRef.current = queueRef.current
        .then(() => commands.resumeAllBindings())
        .catch(console.error);
    };
  }, [listening]);

  return (
    <div>
      <Row
        title={t("settings.meetings.shortcut.title")}
        tip={t("settings.meetings.shortcut.description")}
      >
        <button
          ref={buttonRef}
          type="button"
          onClick={start}
          className={`min-h-8 rounded-xl px-3 text-sm font-semibold transition-shadow focus:outline-none ${
            listening
              ? "bg-logo-primary/20 shadow-[0_0_0_2px_var(--color-logo-primary)]"
              : "cursor-pointer bg-[var(--field-bg)] shadow-[0_0_0_1px_var(--field-ring)] hover:shadow-[0_0_0_1px_var(--color-logo-primary)] focus-visible:shadow-[0_0_0_2px_var(--color-logo-primary)]"
          }`}
        >
          {listening
            ? formatKeyCombination(combo, "macos") ||
              t("settings.meetings.shortcut.press")
            : formatKeyCombination(current, "macos") ||
              t("settings.meetings.shortcut.set")}
        </button>
        {current && !listening && (
          <Button
            variant="secondary"
            onClick={() => {
              say("");
              save("");
            }}
          >
            {t("settings.meetings.shortcut.clear")}
          </Button>
        )}
      </Row>
      <StatusLine text={message} tone={failed ? "error" : "plain"} />
    </div>
  );
};
