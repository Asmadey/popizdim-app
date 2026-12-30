import { create } from "zustand";
import {
  commands,
  events,
  type GoogleStatus,
  type SpeakerModel,
  type SpeakerModelProgress,
} from "@/bindings";

type Progress = Pick<SpeakerModelProgress, "downloaded" | "total">;

interface MeetingStore {
  /** Which half of the section is open. */
  tab: "meetings" | "settings";
  setTab: (tab: "meetings" | "settings") => void;
  /** Whether this Mac can record meetings; null until known. */
  supported: boolean | null;
  /** The speaker model, for meetings and for transcribed files. */
  model: SpeakerModel | null;
  modelProgress: Progress | null;
  modelError: string | null;
  google: GoogleStatus | null;
  googleBusy: boolean;
  googleError: string | null;

  loadSupported: () => Promise<void>;
  refreshModel: () => Promise<void>;
  downloadModel: () => Promise<void>;
  cancelDownload: () => Promise<void>;
  deleteModel: () => Promise<void>;
  refreshGoogle: () => Promise<void>;
  toggleGoogle: () => Promise<void>;
}

/**
 * Downloads and the Google sign-in run for minutes, so their state lives here
 * and not in the settings page: leaving the page must not lose it.
 */
export const useMeetingStore = create<MeetingStore>()((set, get) => {
  // Progress may still arrive after the user has cancelled.
  let cancelled = false;

  const fail = (error: string) =>
    set((state) => ({
      modelProgress: null,
      // A cancelled download comes back as an error; that is no news.
      modelError: error === "cancelled" ? state.modelError : error,
    }));

  // Subscribed once, for the lifetime of the window. A file transcribed from
  // the tray can start the download too.
  events.speakerModelProgress.listen(async ({ payload }) => {
    const { downloaded, total, error } = payload;
    if (error) {
      cancelled = false;
      fail(error);
      await get().refreshModel();
    } else if (total > 0 && downloaded >= total) {
      cancelled = false;
      await get().refreshModel();
      set({ modelProgress: null, modelError: null });
    } else if (!cancelled) {
      set({ modelProgress: { downloaded, total }, modelError: null });
    }
  });

  return {
    tab: "meetings",
    setTab: (tab) => set({ tab }),
    supported: null,
    model: null,
    modelProgress: null,
    modelError: null,
    google: null,
    googleBusy: false,
    googleError: null,

    loadSupported: async () => {
      if (get().supported !== null) return;
      try {
        set({ supported: await commands.isMeetingSupported() });
      } catch (error) {
        console.warn("Failed to check meeting recording support:", error);
      }
    },

    refreshModel: async () => {
      try {
        set({ model: await commands.getSpeakerModel() });
      } catch (error) {
        console.warn("Failed to read the state of the speaker model:", error);
      }
    },

    downloadModel: async () => {
      cancelled = false;
      set({ modelProgress: { downloaded: 0, total: 0 }, modelError: null });
      const result = await commands.downloadSpeakerModel();
      if (result.status === "error") fail(result.error);
      await get().refreshModel();
    },

    cancelDownload: async () => {
      cancelled = true;
      set({ modelProgress: null, modelError: null });
      await commands.cancelSpeakerModelDownload();
      await get().refreshModel();
    },

    deleteModel: async () => {
      const result = await commands.deleteSpeakerModel();
      if (result.status === "error") fail(result.error);
      await get().refreshModel();
    },

    refreshGoogle: async () => {
      try {
        set({ google: await commands.getGoogleStatus() });
      } catch (error) {
        console.warn("Failed to read the Google status:", error);
      }
    },

    toggleGoogle: async () => {
      if (get().googleBusy) return;
      set({ googleBusy: true, googleError: null });
      const result = get().google?.email
        ? await commands.disconnectGoogle()
        : await commands.connectGoogle();
      await get().refreshGoogle();
      set({
        googleBusy: false,
        googleError: result.status === "error" ? result.error : null,
      });
    },
  };
});
