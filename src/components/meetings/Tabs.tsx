import React, { useRef } from "react";

interface TabsProps<T extends string> {
  label: string;
  tabs: { id: T; label: string; panel?: string }[];
  selected: T;
  onSelect: (id: T) => void;
}

/** The two-part switch of the meeting window and the settings section. */
export const Tabs = <T extends string>({
  label,
  tabs,
  selected,
  onSelect,
}: TabsProps<T>): React.ReactElement => {
  const listRef = useRef<HTMLDivElement>(null);
  const onKeyDown = (event: React.KeyboardEvent) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const at = tabs.findIndex((tab) => tab.id === selected);
    const next = (at + 1) % tabs.length;
    onSelect(tabs[next].id);
    (listRef.current?.children[next] as HTMLElement | undefined)?.focus();
  };
  return (
    <div
      ref={listRef}
      className="seg"
      role="tablist"
      aria-label={label}
      onKeyDown={onKeyDown}
    >
      {tabs.map((tab) => (
        <button
          key={tab.id}
          id={`tab-${tab.id}`}
          type="button"
          role="tab"
          aria-selected={tab.id === selected}
          aria-controls={tab.panel}
          tabIndex={tab.id === selected ? 0 : -1}
          onClick={() => onSelect(tab.id)}
        >
          {tab.label}
        </button>
      ))}
    </div>
  );
};
