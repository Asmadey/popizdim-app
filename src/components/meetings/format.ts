import type { MeetingItem } from "@/bindings";
import i18n from "@/i18n";

const two = (n: number) => String(n).padStart(2, "0");

/** 0:42, 12:05, 1:02:05 */
export const clock = (seconds: number): string => {
  const s = Math.max(0, Math.floor(seconds));
  const minutes = Math.floor(s / 60);
  return s >= 3600
    ? `${Math.floor(minutes / 60)}:${two(minutes % 60)}:${two(s % 60)}`
    : `${minutes}:${two(s % 60)}`;
};

export const sameDay = (a: Date, b: Date): boolean =>
  a.toDateString() === b.toDateString();

const dayMonth = (date: Date) =>
  date.toLocaleDateString(i18n.language, {
    day: "numeric",
    month: "long",
    ...(date.getFullYear() === new Date().getFullYear()
      ? {}
      : { year: "numeric" }),
  });

export const timeOf = (date: Date): string =>
  date.toLocaleTimeString(i18n.language, {
    hour: "2-digit",
    minute: "2-digit",
  });

export const whenOf = (date: Date): string =>
  `${dayMonth(date)}, ${timeOf(date)}`;

/** "Today", "Yesterday", then the date. */
export const dayOf = (date: Date): string => {
  const midnight = (d: Date) => new Date(d).setHours(0, 0, 0, 0);
  const days = Math.round((midnight(new Date()) - midnight(date)) / 864e5);
  if (days !== 0 && days !== 1) return dayMonth(date);
  const word = new Intl.RelativeTimeFormat(i18n.language, {
    numeric: "auto",
  }).format(-days, "day");
  return word.charAt(0).toLocaleUpperCase(i18n.language) + word.slice(1);
};

export const lengthOf = (seconds: number): string => {
  if (seconds < 60) return i18n.t("settings.meetings.list.underMinute");
  const unit = (value: number, name: "hour" | "minute") =>
    new Intl.NumberFormat(i18n.language, {
      style: "unit",
      unit: name,
      unitDisplay: "short",
    }).format(value);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  return hours
    ? `${unit(hours, "hour")} ${unit(minutes, "minute")}`
    : unit(minutes, "minute");
};

export const nameOf = (item: MeetingItem): string =>
  item.title.trim() ||
  i18n.t("settings.meetings.list.untitled", {
    when: whenOf(new Date(item.started_at)),
  });
