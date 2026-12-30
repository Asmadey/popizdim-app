import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal, flushSync } from "react-dom";
import { MeetingIcon } from "./MeetingIcon";

interface MenuButtonProps {
  className: string;
  label: string;
  title?: string;
  /** What the button shows. */
  children: React.ReactNode;
  /** `close` gives the focus back to the button. */
  menu: (close: () => void) => React.ReactNode;
}

const MARGIN = 8;
const GAP = 6;

/** A button and the small panel it opens, above or below, inside the window. */
export const MenuButton: React.FC<MenuButtonProps> = ({
  className,
  label,
  title,
  children,
  menu,
}) => {
  const [open, setOpen] = useState(false);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<React.CSSProperties>({});

  const close = () => {
    setOpen(false);
    buttonRef.current?.focus({ preventScroll: true });
  };

  useLayoutEffect(() => {
    if (!open || !menuRef.current || !buttonRef.current) return;
    const at = buttonRef.current.getBoundingClientRect();
    const panel = menuRef.current;
    const put = () => {
      const room = window.innerWidth - panel.offsetWidth - MARGIN;
      const above = at.top > window.innerHeight / 2;
      setPlace({
        left: Math.max(MARGIN, Math.min(room, at.left)),
        // The rest scrolls inside.
        ["--room" as string]: `${
          (above ? at.top : window.innerHeight - at.bottom) - GAP - MARGIN
        }px`,
        ...(above
          ? { bottom: window.innerHeight - at.top + GAP }
          : { top: at.bottom + GAP }),
      });
    };
    put();
    // One panel may give way to another of a different width. At once, or it
    // would be drawn outside of the window for a frame.
    const watch = new ResizeObserver(() => flushSync(put));
    watch.observe(panel);
    (
      menuRef.current.querySelector<HTMLElement>("input") ??
      menuRef.current.querySelector<HTMLElement>("button:not(:disabled)")
    )?.focus({ preventScroll: true });
    return () => watch.disconnect();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onMouseDown = (event: MouseEvent) => {
      const target = event.target as Node;
      if (
        !menuRef.current?.contains(target) &&
        !buttonRef.current?.contains(target)
      )
        setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        if ((event.target as Element).closest?.("[data-own-escape]")) return;
        event.preventDefault();
        event.stopPropagation();
        return close();
      }
      const tab = event.key === "Tab";
      if (!tab && event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
      event.preventDefault();
      const all = [
        ...(menuRef.current?.querySelectorAll<HTMLElement>(
          "input, button:not(:disabled)",
        ) ?? []),
      ];
      const at = all.indexOf(document.activeElement as HTMLElement);
      const down = tab ? !event.shiftKey : event.key === "ArrowDown";
      const step = down ? 1 : -1;
      all[(at + step + all.length) % all.length]?.focus();
    };
    const onResize = () => setOpen(false);
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onResize);
    };
  }, [open]);

  return (
    <>
      <button
        ref={buttonRef}
        type="button"
        className={className}
        aria-label={label}
        title={title}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        {children}
      </button>
      {open &&
        createPortal(
          <div className="meet-ui">
            <div
              ref={menuRef}
              className="menu"
              role="dialog"
              aria-label={label}
              style={place}
            >
              {menu(close)}
            </div>
          </div>,
          document.body,
        )}
    </>
  );
};

/** One of several choices; the chosen one has a tick. */
export const MenuCheck: React.FC<{
  label: string;
  on: boolean;
  onClick: () => void;
}> = ({ label, on, onClick }) => (
  <button type="button" aria-pressed={on} onClick={onClick}>
    <span>{label}</span>
    {on && <MeetingIcon name="check" />}
  </button>
);

export const MenuItem: React.FC<{
  label: string;
  onClick: () => void;
  disabled?: boolean;
  className?: string;
}> = ({ label, ...props }) => (
  <button type="button" {...props}>
    <span>{label}</span>
  </button>
);
