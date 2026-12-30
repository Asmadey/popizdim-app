import React from "react";

// From the approved prototype; many of them are Lucide's.
const PATHS = {
  spark:
    "M11 2.8a1 1 0 0 1 2 0l1 5.6a2 2 0 0 0 1.6 1.6l5.6 1a1 1 0 0 1 0 2l-5.6 1a2 2 0 0 0-1.6 1.6l-1 5.6a1 1 0 0 1-2 0l-1-5.6A2 2 0 0 0 8.4 14l-5.6-1a1 1 0 0 1 0-2l5.6-1A2 2 0 0 0 10 8.4zM20 2v4M22 4h-4",
  mic: "M12 19v3M19 10v2a7 7 0 0 1-14 0v-2M12 2a3 3 0 0 1 3 3v7a3 3 0 0 1-6 0V5a3 3 0 0 1 3-3z",
  users:
    "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M16 3.1a4 4 0 0 1 0 7.8M22 21v-2a4 4 0 0 0-3-3.9M9 3a4 4 0 1 0 0 8 4 4 0 0 0 0-8",
  cloud:
    "M12 13v8M4 14.9A7 7 0 1 1 15.7 8h1.8a4.5 4.5 0 0 1 2.5 8.2M8 17l4-4 4 4",
  check: "M20 6 9 17l-5-5",
  down: "m6 9 6 6 6-6",
  up: "M12 19V5M5 12l7-7 7 7",
  end: "M12 5v14M5 12l7 7 7-7",
  x: "M18 6 6 18M6 6l12 12",
  more: "M5 12h.01M12 12h.01M19 12h.01",
  tag: "M12.6 2.6A2 2 0 0 0 11.2 2H4a2 2 0 0 0-2 2v7.2a2 2 0 0 0 .6 1.4l8.7 8.7a2.4 2.4 0 0 0 3.4 0l6.6-6.6a2.4 2.4 0 0 0 0-3.4zM7.5 7.5h.01",
  fresh:
    "M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7M18.4 2.6a2.1 2.1 0 0 1 3 3L12 15l-4 1 1-4z",
  big: "M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7",
  small: "M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7",
  search: "M21 21l-4.3-4.3M11 3a8 8 0 1 0 0 16 8 8 0 0 0 0-16",
  cloudok:
    "M5 17.743A7 7 0 1 1 15.71 10h1.79a4.5 4.5 0 0 1 1.5 8.742M17 15l-5.5 5.5L9 18",
  cloudno:
    "M5 17.743A7 7 0 1 1 15.71 10h1.79a4.5 4.5 0 0 1 1.5 8.742M9.5 15.2l5 5M14.5 15.2l-5 5",
  ban: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18M5.7 5.7l12.6 12.6",
  link: "M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7",
  trash: "M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5",
  lock: "M6 11h12a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-6a2 2 0 0 1 2-2zM8 11V7a4 4 0 0 1 8 0v4",
  folderplus:
    "M4 20a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4.5l2 3H20a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2zM12 10v6M9 13h6",
  grid: "M4 6h16M4 12h16M4 18h16",
};

export type MeetingIconName = keyof typeof PATHS;

export const MeetingIcon: React.FC<{ name: MeetingIconName }> = ({ name }) => (
  <svg
    className="i"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth={2.25}
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d={PATHS[name]} />
  </svg>
);

interface IconButtonProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  icon?: MeetingIconName;
  label: string;
}

/** A button that shows only a sign; its name is for the tooltip and VoiceOver. */
export const IconButton = React.forwardRef<HTMLButtonElement, IconButtonProps>(
  ({ icon, label, className = "icon", children, ...props }, ref) => (
    <button
      ref={ref}
      type="button"
      className={className}
      aria-label={label}
      title={label}
      {...props}
    >
      {icon ? <MeetingIcon name={icon} /> : children}
    </button>
  ),
);
IconButton.displayName = "IconButton";
