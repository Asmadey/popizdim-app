import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import {
  commands,
  events,
  type AppSettings,
  type ChatMessage,
  type MeetingAnswer,
  type MeetingDetails,
  type MeetingLine,
  type MeetingLive,
  type MeetingLiveState,
  type MeetingNotes,
  type NoteBlock,
} from "@/bindings";
import i18n from "@/i18n";
import { attempt, inCabinet } from "@/components/meetings/actions";
import { notify, notifyError } from "@/components/meetings/Notice";
import {
  movePlace,
  placeOf,
  readCategories,
  usePlaces,
  type Place,
} from "@/components/meetings/places";
import type { NotesEditor } from "./editor";
import { mergeNotes, sameNotes } from "./merge";
import { summaryOf } from "./summary";

export const ME = "me";
export const OTHER = "other";

const SAVE_PAUSE_MS = 600;
const SAVED_SHOWN_MS = 1000;
/** Smaller differences are only the delay of the event. */
const CLOCK_TOLERANCE_MS = 2000;
/** Processing may cut or add a moment of silence. */
const DURATION_TOLERANCE_MS = 5000;

export type Tab = "notes" | "feed";
export type Problem = "key" | "model" | "fail";

/** A question on its way. The backend adds both to the chat at the end. */
interface Answer {
  question: string;
  text: string;
  knownMs: number | null;
  /** The length of the chat it was asked in. */
  after: number;
  /** The backend has it; until then the events are of an earlier answer. */
  sent: boolean;
}

interface WindowState {
  meeting: MeetingDetails | null;
  /** Deleted, or its folder is gone. */
  gone: boolean;
  /** Some meeting is being recorded, not necessarily this one. */
  anyRecording: boolean;
  settings: AppSettings | null;
  tab: Tab;
  /** Follow the end of the feed. */
  pinned: boolean;
  draft: MeetingLine | null;
  live: MeetingLiveState | null;
  /** The recording's length at a moment of `performance.now()`. */
  clock: { ms: number; at: number };
  title: string;
  saved: boolean;
  writing: boolean;
  problem: Problem | null;
  hasModelNotes: boolean;
  chatOpen: boolean;
  chatBig: boolean;
  answer: Answer | null;
  /** The question the model did not answer. */
  unanswered: string | null;
}

export const useMeetingWindow = create<WindowState>(() => ({
  meeting: null,
  gone: false,
  anyRecording: false,
  settings: null,
  tab: "notes",
  pinned: true,
  draft: null,
  live: null,
  clock: { ms: 0, at: 0 },
  title: "",
  saved: false,
  writing: false,
  problem: null,
  hasModelNotes: false,
  chatOpen: false,
  chatBig: false,
  answer: null,
  unanswered: null,
}));

const get = useMeetingWindow.getState;
const set = useMeetingWindow.setState;

/** Written many times a second, so it is not part of the state. */
export const recordingLevel = { current: { value: 0, at: 0 } };

export const isRecording = (state: WindowState): boolean =>
  state.meeting?.item.state === "recording";

export const speakerName = (
  speaker: string,
  names: MeetingDetails["speakers"],
): string => {
  if (speaker === ME) return i18n.t("meetingWindow.me");
  if (speaker === OTHER) return i18n.t("meetingWindow.other");
  return names[speaker] || i18n.t("meetingWindow.speaker", { number: speaker });
};

/* ---------- What the window works with ---------- */

let editor: NotesEditor | null = null;
let currentId: string | null = null;
let notesTimer = 0;
let titleTimer = 0;
let savedTimer = 0;
/** What the backend has, to tell the owner's edits from its news. */
let storedNotes: NoteBlock[] = [];
let storedTitle = "";
let notesDirty = false;
let titleDirty = false;
/** The owner's text when the model began to write. */
let notesBefore: NoteBlock[] | null = null;
/** The notes being written were stopped here; late text of them is ignored. */
let notesStopped = false;
/** Lines that came while the meeting was being read. */
let arrived: MeetingLine[] | null = null;
let request = 0;
/** News that is being read: the notes are not saved over it. */
let reading: Promise<void> | null = null;
/** Notes of the backend that wait for the end of a word being composed. */
let waiting: NoteBlock[] | null = null;

const updateMeeting = (
  change: (meeting: MeetingDetails) => Partial<MeetingDetails>,
) =>
  set(({ meeting }) => ({
    meeting: meeting && { ...meeting, ...change(meeting) },
  }));

/** The editor is a part of the page that lives as long as the window. */
export const connectEditor = (instance: NotesEditor | null): void => {
  editor = instance;
  if (get().meeting) instance?.set(storedNotes);
};
export const getEditor = (): NotesEditor | null => editor;

/* ---------- Saving ---------- */

/** The last change on its way to the backend. */
let sending: Promise<unknown> | null = null;
let sent = 0;

/**
 * Changes go one after another: two saves at once could be written in the
 * wrong order. The first one leaves right away, before a window closes.
 */
const send = <T>(change: () => Promise<T>): Promise<T> => {
  sent++;
  const result = sending ? sending.then(change) : change();
  const mine = result
    .catch(() => {})
    .then(() => {
      if (sending === mine) sending = null;
    });
  sending = mine;
  return result;
};

const showSaved = () => {
  window.clearTimeout(savedTimer);
  set({ saved: true });
  savedTimer = window.setTimeout(() => set({ saved: false }), SAVED_SHOWN_MS);
};

const saveNotesSoon = () => {
  window.clearTimeout(notesTimer);
  notesTimer = window.setTimeout(async () => {
    await reading;
    // Half a word is not saved; its end starts the pause again.
    if (!editor?.composing()) await saveNotes();
  }, SAVE_PAUSE_MS);
};

const saveNotes = async () => {
  window.clearTimeout(notesTimer);
  const id = currentId;
  // While the model writes, the editor shows what the backend is to save.
  if (!notesDirty || !id || !editor || get().writing) return;
  if (waiting) takeNotesOf(waiting);
  notesDirty = false;
  const notes = editor.blocks();
  const before = storedNotes;
  if (sameNotes(notes, before)) return;
  storedNotes = notes;
  const done = await send(() => attempt(commands.saveMeetingNotes(id, notes)));
  if (id !== currentId) return;
  if (done) return showSaved();
  // The next pause in typing tries again.
  notesDirty = true;
  if (storedNotes === notes) storedNotes = before;
};

/** As the backend keeps it. */
const oneLine = (text: string) => text.trim().replace(/\s+/g, " ");

const saveTitle = async () => {
  window.clearTimeout(titleTimer);
  const id = currentId;
  if (!titleDirty || !id) return;
  titleDirty = false;
  const title = oneLine(get().title);
  const before = storedTitle;
  if (title === before) return;
  storedTitle = title;
  updateMeeting(({ item }) => ({ item: { ...item, title } }));
  const done = await send(() => attempt(commands.renameMeeting(id, title)));
  if (id !== currentId) return;
  if (done) return showSaved();
  titleDirty = true;
  if (storedTitle === title) storedTitle = before;
};

/** Both leave at once: the window may be on its way out. */
const saveNow = () => Promise.all([saveNotes(), saveTitle()]);

/** What was typed up to now is in the backend when this comes back. */
export const flushEdits = async (): Promise<void> => {
  await reading;
  await saveNow();
  // Also what had left before.
  await sending;
};

export const notesChanged = (): void => {
  notesDirty = true;
  if (waiting && !editor?.composing()) takeNotesOf(waiting);
  set({ hasModelNotes: editor?.hasModel() ?? false });
  saveNotesSoon();
};

export const changeTitle = (title: string): void => {
  titleDirty = true;
  set({ title: title.replace(/\n/g, " ") });
  window.clearTimeout(titleTimer);
  titleTimer = window.setTimeout(saveTitle, SAVE_PAUSE_MS);
};

/* ---------- Reading a meeting ---------- */

const mergeLines = (
  lines: MeetingLine[],
  news: MeetingLine[],
): MeetingLine[] => {
  if (!news.length) return lines;
  const key = (line: MeetingLine) =>
    `${line.start_ms}:${line.speaker === ME ? ME : ""}`;
  const all = new Map(lines.map((line) => [key(line), line]));
  for (const line of news) all.set(key(line), line);
  return [...all.values()].sort((a, b) => a.start_ms - b.start_ms);
};

export const notesAreDue = (state: WindowState): boolean => {
  if (!state.meeting || state.writing) return false;
  const { item, notes_until_ms } = state.meeting;
  if (item.state === "recording") return false;
  return notes_until_ms === null
    ? !state.hasModelNotes
    : item.duration_secs * 1000 > notes_until_ms + DURATION_TOLERANCE_MS;
};

/** The window offers to write notes: they are due and a model can be asked. */
export const notesAreOffered = (state: WindowState): boolean =>
  notesAreDue(state) && state.problem !== "key" && state.problem !== "model";

const noteTransition = (
  before: MeetingDetails["item"] | undefined,
  after: MeetingDetails["item"],
) => {
  if (after.state !== "recording" || before?.state === "recording") return;
  notesStopped = false;
  set({ tab: "feed", pinned: true, problem: null, live: null, draft: null });
};

/** The title and the notes of the backend, around what is being typed. */
const takeTexts = (title: string, notes: NoteBlock[]) => {
  // The spaces of a title in the middle of typing are not news.
  if (title !== storedTitle && !titleDirty && title !== oneLine(get().title))
    set({ title });
  storedTitle = title;

  // The model's text is shown as it comes; it is in the document at the end.
  if (get().writing) return;
  // The page is not drawn yet; the editor starts with these.
  if (!editor) {
    storedNotes = notes;
    set({ hasModelNotes: notes.some((note) => note.ai) });
    return;
  }
  if (notesBefore === null && sameNotes(notes, storedNotes)) return;
  if (editor.composing()) waiting = notes;
  else takeNotesOf(notes);
};

const takeNotesOf = (notes: NoteBlock[]) => {
  waiting = null;
  if (!editor) return;
  const wrote = notesBefore !== null;
  const mine = notesBefore ?? editor.blocks();
  const next = notesDirty ? mergeNotes(storedNotes, mine, notes) : notes;
  storedNotes = notes;
  notesBefore = null;
  // The notes from before the model wrote are remembered already.
  if (!sameNotes(editor.blocks(), next)) editor.update(next, !wrote);
  set({ hasModelNotes: editor.hasModel() });
  notesDirty = !sameNotes(next, notes);
  if (notesDirty) saveNotesSoon();
};

/** An answer that was read before the last save would take the edit back. */
const readFresh = async (id: string) => {
  for (;;) {
    while (sending) await sending;
    const seen = sent;
    const answer = await Promise.all([
      commands
        .getMeeting(id)
        .catch((error: unknown) => ({ status: "error" as const, error })),
      commands.getMeetingStatus().catch(() => null),
    ]);
    if (seen === sent || id !== currentId) return answer;
  }
};

const readMeeting = (id: string): Promise<void> => {
  if (id === leaving) return Promise.resolve();
  const mine = ++request;
  const read = async () => {
    arrived = [];
    const [result, status] = await readFresh(id);
    if (id !== currentId || id === leaving) return;
    // A later question has a later answer; whoever waits here needs that one.
    if (mine !== request) return reading ?? undefined;
    if (status) takeStatus(status.phase === "recording", status.elapsed_secs);
    if (result.status === "error") {
      console.warn("Failed to read the meeting:", result.error);
      set({ gone: true });
      return;
    }
    const meeting = result.data;
    const { meeting: before, answer } = get();
    noteTransition(before?.item, meeting.item);
    set({
      gone: false,
      meeting: {
        ...meeting,
        lines: mergeLines(meeting.lines, arrived ?? []),
      },
      // The chat has it now.
      ...(answer && meeting.chat.length > answer.after ? { answer: null } : {}),
      ...(meeting.item.state === "recording"
        ? {}
        : { draft: null, live: null }),
    });
    arrived = null;
    takeTexts(meeting.item.title, meeting.notes);
  };
  reading = read().finally(() => {
    if (mine === request) reading = null;
  });
  return reading;
};

export const showMeeting = async (id: string): Promise<void> => {
  // Opened again before it was gone: it stays.
  if (id === leaving) return bringBack(id);
  void finishDelete();
  if (id === currentId) return readMeeting(id);
  void saveNow();
  currentId = id;
  notesDirty = titleDirty = false;
  storedNotes = [];
  storedTitle = "";
  notesBefore = waiting = null;
  notesStopped = false;
  editor?.set([]);
  editor?.setEditable(true);
  set({
    meeting: null,
    gone: false,
    tab: "notes",
    pinned: true,
    draft: null,
    live: null,
    title: "",
    saved: false,
    writing: false,
    problem: null,
    hasModelNotes: false,
    chatOpen: false,
    chatBig: false,
    answer: null,
    unanswered: null,
  });
  await readMeeting(id);
};

const readSettings = async () => {
  const result = await commands.getAppSettings().catch(() => null);
  if (result?.status !== "ok") return;
  set({ settings: result.data });
  const { problem } = get();
  const { needsKey, model } = summaryOf(result.data);
  if ((problem === "key" && !needsKey) || (problem === "model" && model))
    set({ problem: null });
};

/* ---------- Recording ---------- */

const setClock = (ms: number) => set({ clock: { ms, at: performance.now() } });

export const elapsedMs = (state: WindowState): number =>
  isRecording(state)
    ? state.clock.ms + performance.now() - state.clock.at
    : (state.meeting?.item.duration_secs ?? 0) * 1000;

const takeStatus = (recording: boolean, elapsedSecs: number) => {
  set({ anyRecording: recording });
  const state = get();
  // The live feed tells the time of this meeting more often.
  if (!recording || state.live) return;
  const off = Math.abs(elapsedMs(state) - elapsedSecs * 1000);
  if (!isRecording(state) || off > CLOCK_TOLERANCE_MS)
    setClock(elapsedSecs * 1000);
};

const takeLive = (news: MeetingLive) => {
  if (news.id !== currentId) return;
  arrived?.push(...news.lines);
  const state = get();
  const off = Math.abs(elapsedMs(state) - news.elapsed_ms);
  if (!state.live || !isRecording(state) || off > CLOCK_TOLERANCE_MS)
    setClock(news.elapsed_ms);
  set({ draft: news.draft, live: news.state });
  if (news.lines.length)
    updateMeeting(({ lines }) => ({ lines: mergeLines(lines, news.lines) }));
};

export const stopRecording = async (): Promise<boolean> => {
  const id = currentId;
  const done = await attempt(commands.stopMeeting());
  if (id) await readMeeting(id);
  return !!done;
};

export const resumeRecording = async (): Promise<void> => {
  const id = currentId;
  if (!id) return;
  await flushEdits();
  await attempt(commands.resumeMeeting(id));
  await readMeeting(id);
};

/** The backend changes the name in the notes and in the chat as well. */
export const renameSpeaker = async (
  speaker: string,
  name: string,
): Promise<void> => {
  const { meeting } = get();
  if (!meeting) return;
  const { id } = meeting.item;
  const before = speakerName(speaker, meeting.speakers);
  if (!name || name === before) return;
  // What has just been typed may have the old name in it.
  await flushEdits();
  const done = await send(() =>
    attempt(commands.renameMeetingSpeaker(id, speaker, name)),
  );
  if (!done || id !== currentId) return;
  await readMeeting(id);
  if (id !== currentId) return;
  showSaved();
  notify(i18n.t("meetingWindow.renamed", { before, after: name }));
};

/* ---------- Notes from the model ---------- */

/** What stands in the way of asking the model, if anything. */
const obstacle = (): Problem | null => {
  const { settings } = get();
  if (!settings) return null;
  const { needsKey, model, needsModel } = summaryOf(settings);
  return needsKey ? "key" : needsModel && !model ? "model" : null;
};

/** The text of the model that is on the screen. */
let lastNotes = "";

const beginWriting = () => {
  window.clearTimeout(notesTimer);
  notesBefore ??= editor?.blocks() ?? [];
  lastNotes = "";
  editor?.setEditable(false);
  set({ writing: true, problem: null, chatOpen: false, chatBig: false });
};

/** The backend has saved the notes by now; the editor takes them from there. */
const endWriting = async (failed: boolean) => {
  const id = currentId;
  if (!id) return;
  editor?.stream(lastNotes, true);
  set({ writing: false, problem: failed ? "fail" : null });
  await readMeeting(id);
  if (id !== currentId || get().writing) return;
  // Not earlier: what is typed before the saved text comes would be lost.
  editor?.setEditable(true);
  if (!failed) showSaved();
};

export const writeNotes = async (): Promise<void> => {
  const id = currentId;
  const state = get();
  if (!id || isRecording(state) || state.writing) return;
  set({ tab: "notes" });
  const problem = obstacle();
  if (problem) return set({ problem });
  await flushEdits();
  if (id !== currentId || get().writing) return;
  notesStopped = false;
  beginWriting();
  if (!(await attempt(commands.writeMeetingNotes(id))) && id === currentId) {
    if (get().writing) await endWriting(true);
  }
};

const takeNotes = (news: MeetingNotes) => {
  // Before the meeting is there, its text has nowhere to go.
  if (news.id !== currentId || notesStopped || !get().meeting) return;
  // Written by itself after a stop, or started before the window opened.
  if (!get().writing) {
    if (news.done) {
      if (news.error) set({ problem: obstacle() ?? "fail" });
      return;
    }
    void saveNotes();
    beginWriting();
  }
  if (news.text && !lastNotes) {
    editor?.record();
    editor?.dropModel();
  }
  if (news.text) {
    lastNotes = news.text;
    editor?.stream(news.text, false);
  }
  if (news.done) void endWriting(!!news.error);
};

export const stopWriting = async (): Promise<void> => {
  const id = currentId;
  if (!id || !get().writing) return;
  notesStopped = true;
  // What has been written stays, and is saved when this comes back.
  await attempt(commands.cancelMeetingNotes(id));
  if (id === currentId) await endWriting(false);
};

/* ---------- Chat ---------- */

export const openChat = (): void => set({ chatOpen: true });
export const closeChat = (): void => set({ chatOpen: false, chatBig: false });

const replaceChat = async (chat: ChatMessage[]) => {
  const id = currentId;
  if (!id) return;
  updateMeeting(() => ({ chat }));
  await send(() => attempt(commands.setMeetingChat(id, chat)));
};

/** The chat with the question that is not in it yet. */
const chatWith = (answer: Answer | null): ChatMessage[] => {
  const chat = get().meeting?.chat ?? [];
  if (!answer) return chat;
  const { question, text, knownMs: known_ms } = answer;
  return [
    ...chat,
    { mine: true, text: question, known_ms },
    ...(text.trim() ? [{ mine: false, text, known_ms }] : []),
  ];
};

/** False when the question could not be asked and has to stay in the field. */
export const ask = async (text: string): Promise<boolean> => {
  const question = text.trim();
  const id = currentId;
  if (!question || !id || get().answer) return false;
  openChat();
  if (obstacle()) return false;
  const state = get();
  const answer: Answer = {
    question,
    text: "",
    knownMs: isRecording(state) ? Math.round(elapsedMs(state)) : null,
    after: state.meeting?.chat.length ?? 0,
    sent: false,
  };
  set({ answer, unanswered: null });
  // The answer has to know the notes as they are now.
  await flushEdits();
  // A new chat was started, or another meeting opened.
  if (id !== currentId || get().answer !== answer) return true;
  set({ answer: { ...answer, sent: true } });
  void attempt(commands.askMeeting(id, question)).then((done) => {
    if (!done && id === currentId && get().answer) failAnswer();
  });
  return true;
};

const failAnswer = () =>
  set(({ answer }) => ({
    answer: null,
    unanswered: answer?.question ?? null,
  }));

/** The backend adds the question and the answer to the chat before the end. */
const endAnswer = async (id: string) => {
  const { answer } = get();
  await readMeeting(id);
  if (get().answer === answer) set({ answer: null });
};

const takeAnswer = ({ id, text, done, error }: MeetingAnswer) => {
  const { answer } = get();
  if (id !== currentId || !answer?.sent) return;
  if (error || (done && !text.trim())) return failAnswer();
  set({ answer: { ...answer, text } });
  if (done) void endAnswer(id);
};

export const stopAnswer = async (): Promise<void> => {
  const id = currentId;
  const asked = get().answer;
  if (!id || !asked) return;
  if (asked.sent) {
    await attempt(commands.cancelMeetingAnswer(id));
    if (id !== currentId) return;
    await endAnswer(id);
  } else set({ answer: null });
  if (id !== currentId || get().unanswered) return;
  // Stopped before the first word: the question alone is not saved there.
  if (get().meeting?.chat.length === asked.after)
    await replaceChat(chatWith({ ...asked, text: "" }));
};

export const retryQuestion = async (): Promise<void> => {
  const question = get().unanswered;
  if (question) await ask(question);
};

export const newChat = (): void => {
  const id = currentId;
  if (!id) return;
  const old = chatWith(get().answer);
  set({ answer: null, unanswered: null });
  // An answer on its way is given up there together with the old chat.
  void replaceChat([]);
  notify(i18n.t("meetingWindow.chat.started"), {
    action: {
      label: i18n.t("meetingWindow.restore"),
      run: () => {
        if (id !== currentId) return;
        void replaceChat(old);
        openChat();
      },
    },
  });
};

export const insertIntoNotes = (text: string): void => {
  if (get().writing) return notify(i18n.t("meetingWindow.chat.wait"));
  if (!editor) return;
  editor.record();
  editor.append(text);
  closeChat();
  set({ tab: "notes" });
  requestAnimationFrame(() =>
    document.getElementById("notes")?.scrollTo({ top: 1e6 }),
  );
  notify(i18n.t("meetingWindow.chat.inserted"), {
    action: {
      label: i18n.t("meetingWindow.chat.undo"),
      run: () => editor?.undo(),
    },
    brief: true,
  });
};

/* ---------- Other actions ---------- */

export const upload = async (): Promise<void> => {
  const item = get().meeting?.item;
  if (!item) return;
  await flushEdits();
  const before = get().meeting?.item.cloud ?? item.cloud;
  const mark = (cloud: typeof item.cloud) => {
    if (item.id === currentId)
      updateMeeting((meeting) => ({ item: { ...meeting.item, cloud } }));
  };
  mark("busy");
  if (!(await attempt(commands.uploadMeeting(item.id)))) mark(before);
};

const setPlace = async (id: string, place: Place): Promise<boolean> => {
  const { categoryId, team } = place;
  if (id === currentId)
    updateMeeting(({ item }) => ({
      item: { ...item, category_id: categoryId, team },
    }));
  const done = await send(() =>
    attempt(commands.setMeetingPlace(id, categoryId, team)),
  );
  if (!done && id === currentId) await readMeeting(id);
  return !!done;
};

export const moveThisMeeting = async (place: Place): Promise<void> => {
  const item = get().meeting?.item;
  if (!item) return;
  const from = placeOf(item, usePlaces.getState().categories);
  await movePlace(from, place, (to) => setPlace(item.id, to));
};

export const rereadMeeting = async (): Promise<void> => {
  if (currentId) await readMeeting(currentId);
};

export const chooseModel = async (
  provider: string,
  model: string,
): Promise<void> => {
  const { settings } = get();
  if (!settings) return;
  const patch = {
    meeting_summary_provider_id: provider,
    meeting_summary_models: {
      ...settings.meeting_summary_models,
      [provider]: model,
    },
  };
  set({ settings: { ...settings, ...patch } });
  await attempt(commands.updateMeetingSettings(patch));
  await readSettings();
};

export const openSettings = async (): Promise<void> => {
  try {
    await events.showSection.emit({ section: "meetings/settings" });
    await commands.showMainWindowCommand();
  } catch (error) {
    notifyError(String(error));
  }
};

/** The meeting that goes to the Trash once its notice has left. */
let leaving: string | null = null;

const bringBack = (id: string) => {
  leaving = null;
  if (id === currentId) void readMeeting(id);
};

const finishDelete = async () => {
  const id = leaving;
  if (!id) return;
  leaving = null;
  // The backend closes the window that shows a deleted meeting.
  if (!(await attempt(commands.deleteMeeting(id)))) bringBack(id);
};

/**
 * The window goes away together with its meeting, and the way back with it. So
 * the meeting is deleted only when the notice with that way back is over.
 */
export const deleteThisMeeting = async (): Promise<void> => {
  const item = get().meeting?.item;
  if (!item) return;
  await flushEdits();
  if (item.id !== currentId) return;
  leaving = item.id;
  set({ gone: true });
  notify(
    i18n.t(
      inCabinet(item)
        ? "meetingWindow.menu.deletedCabinet"
        : "meetingWindow.menu.deleted",
    ),
    {
      action: {
        label: i18n.t("meetingWindow.restore"),
        run: () => bringBack(item.id),
      },
      onGone: () => void finishDelete(),
    },
  );
};

/* ---------- News from the backend ---------- */

let started = false;

export const startMeetingWindow = (): void => {
  if (started) return;
  started = true;

  let toldWhat = false;
  events.meetingWindowShow.listen(({ payload }) => {
    toldWhat = true;
    void showMeeting(payload.id);
  });
  commands
    .currentWindowMeeting()
    .then((result) => {
      if (!toldWhat && result.status === "ok" && result.data)
        void showMeeting(result.data);
    })
    .catch((error) => console.warn("Failed to find the meeting:", error));

  events.meetingsChanged.listen(({ payload }) => {
    if (currentId && (!payload.id || payload.id === currentId))
      void readMeeting(currentId);
    if (!payload.id) void readCategories();
  });
  events.meetingStatus.listen(({ payload }) =>
    takeStatus(payload.phase === "recording", payload.elapsed_secs),
  );
  events.meetingLive.listen(({ payload }) => takeLive(payload));
  events.meetingLevel.listen(({ payload }) => {
    recordingLevel.current = { value: payload.level, at: performance.now() };
  });
  events.meetingNotes.listen(({ payload }) => takeNotes(payload));
  events.meetingAnswer.listen(({ payload }) => takeAnswer(payload));

  void readSettings();
  void readCategories();
  // Not every change of a setting has an event; the key is typed in the other
  // window, so it is read again on the way back.
  listen("settings-changed", readSettings);
  window.addEventListener("focus", readSettings);

  const leave = () => {
    void saveNow();
    if (document.hidden) void finishDelete();
  };
  window.addEventListener("blur", leave);
  // The window is only hidden when it is closed.
  document.addEventListener("visibilitychange", leave);
  window.addEventListener("pagehide", leave);
};
