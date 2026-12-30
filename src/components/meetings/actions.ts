import { Window } from "@tauri-apps/api/window";
import { openUrl } from "@tauri-apps/plugin-opener";
import { commands, type MeetingItem } from "@/bindings";
import { copyToClipboard } from "@/components/settings/history/clipboard";
import i18n from "@/i18n";
import { notify, notifyError } from "./Notice";

type Outcome<T> =
  | { status: "ok"; data: T }
  | { status: "error"; error: string };

/** Runs a command; shows what went wrong and returns null in that case. */
export const attempt = async <T>(
  command: Promise<Outcome<T>>,
): Promise<{ data: T } | null> => {
  const result = await command.catch((error: unknown) => ({
    status: "error" as const,
    error: String(error),
  }));
  if (result.status === "ok") return { data: result.data };
  notifyError(result.error);
  return null;
};

export const inCabinet = (item: MeetingItem): boolean => !!item.cabinet_url;

/** True when the text is in the clipboard; otherwise says so. */
export const copyLink = async (url: string): Promise<boolean> => {
  const copied = await copyToClipboard(url);
  if (!copied) notify(i18n.t("meetingWindow.cloud.linkNotCopied"));
  return copied;
};

export const openPage = (url: string): void => {
  openUrl(url).catch((error) => notifyError(String(error)));
};

export const openCabinet = (item: MeetingItem): void => {
  if (item.cabinet_url) openPage(item.cabinet_url);
};

/** The meeting on screen in the meeting window; the window may be closed. */
export const meetingInWindow = async (): Promise<string | null> => {
  try {
    const shown = await Window.getByLabel("meeting");
    if (!(await shown?.isVisible())) return null;
    const result = await commands.currentWindowMeeting();
    return result.status === "ok" ? result.data : null;
  } catch {
    return null;
  }
};

/** To the Trash, with a way back for as long as the notice is shown. */
export const deleteWithUndo = async (
  item: MeetingItem,
  onRestored: () => void,
): Promise<boolean> => {
  if (!(await attempt(commands.deleteMeeting(item.id)))) return false;
  notify(
    i18n.t(
      inCabinet(item)
        ? "meetingWindow.menu.deletedCabinet"
        : "meetingWindow.menu.deleted",
    ),
    {
      action: {
        label: i18n.t("meetingWindow.restore"),
        run: async () => {
          if (await attempt(commands.restoreMeeting(item.id))) onRestored();
        },
      },
    },
  );
  return true;
};
