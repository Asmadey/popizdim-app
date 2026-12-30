import React from "react";
import ReactDOM from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import MeetingWindow from "./MeetingWindow";
import { startMeetingWindow } from "./store";
import {
  applyTheme,
  getStoredTheme,
  syncThemeFromSettings,
} from "@/lib/utils/theme";
import type { Theme } from "@/bindings";
import { syncLanguageFromSettings } from "@/i18n";
import "@/App.css";
import "@/components/meetings/meetings.css";
import "./MeetingWindow.css";

// A separate webview, like the recording overlay: it follows the theme itself.
applyTheme(getStoredTheme());
syncThemeFromSettings();
listen<Theme>("theme-changed", (event) => applyTheme(event.payload));
window.addEventListener("focus", () => void syncLanguageFromSettings());

startMeetingWindow();

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <MeetingWindow />
  </React.StrictMode>,
);
