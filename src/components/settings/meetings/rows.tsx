import React, { useEffect, useState } from "react";
import { SettingContainer } from "../../ui/SettingContainer";
import { Input } from "../../ui/Input";
import { ToggleSwitch } from "../../ui/ToggleSwitch";
import { SettingsGroup } from "../../ui/SettingsGroup";

/** Width of the text fields; narrower in the smallest window. */
const FIELD_WIDTH = "w-[190px] min-[740px]:w-[250px]";

// `inert` is not typed in React 18.
export const inertWhen = (off: boolean) =>
  off ? ({ inert: "" } as Record<string, string>) : {};

interface RowProps {
  title: string;
  tip?: string;
  /** Said right in the row, under the title. */
  note?: string;
  children: React.ReactNode;
}

/** A settings row; the info icon appears only when there is something to say. */
export const Row: React.FC<RowProps> = ({ title, tip, note, children }) => (
  <SettingContainer
    title={title}
    description={note ?? tip ?? ""}
    descriptionMode={note ? "note" : tip ? "tooltip" : "inline"}
    grouped
  >
    <div className="flex items-center gap-2 ps-3">{children}</div>
  </SettingContainer>
);

/** The line under a row: what is going on, and what can be done about it. */
export const StatusLine: React.FC<{
  tone?: "plain" | "error";
  text?: React.ReactNode;
  children?: React.ReactNode;
}> = ({ tone = "plain", text, children }) => (
  <div
    role="status"
    className={`flex items-center gap-3 px-4 text-xs ${text || children ? "pb-3" : ""} ${
      tone === "error" ? "text-error" : "text-text/60"
    }`}
  >
    {text && (
      <span className="min-w-0 flex-1 leading-snug [overflow-wrap:anywhere]">
        {text}
      </span>
    )}
    {children}
  </div>
);

interface DraftInputProps {
  value: string;
  onCommit: (value: string) => void;
  label: string;
  placeholder?: string;
  type?: "text" | "password";
}

/** Saves when the field is left or Enter is pressed, not on every letter. */
export const DraftInput: React.FC<DraftInputProps> = ({
  value,
  onCommit,
  label,
  placeholder,
  type = "text",
}) => {
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);

  return (
    <Input
      type={type}
      value={draft}
      aria-label={label}
      placeholder={placeholder}
      autoComplete="off"
      spellCheck={false}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={() => {
        const next = draft.trim();
        setDraft(next);
        if (next !== value) onCommit(next);
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter") event.currentTarget.blur();
      }}
      className={FIELD_WIDTH}
    />
  );
};

interface SwitchedGroupProps {
  title: string;
  label: string;
  tip: string;
  checked: boolean;
  /** The whole section is off and already dimmed: do not dim twice. */
  sectionOff: boolean;
  onChange: (checked: boolean) => void;
  children: React.ReactNode;
}

/** A group whose first row turns the rest of it on and off. */
export const SwitchedGroup: React.FC<SwitchedGroupProps> = ({
  title,
  label,
  tip,
  checked,
  sectionOff,
  onChange,
  children,
}) => (
  <SettingsGroup title={title}>
    <ToggleSwitch
      checked={checked}
      onChange={onChange}
      label={label}
      description={tip}
      grouped
    />
    <div
      className={`divide-y divide-[color:var(--glass-hairline)] ${
        checked ? "" : "pointer-events-none select-none"
      } ${checked || sectionOff ? "" : "opacity-50"}`}
      aria-disabled={!checked}
      {...inertWhen(!checked)}
    >
      {children}
    </div>
  </SettingsGroup>
);
