# Запись встречи

Agreed with the owner on 2026-12-29. Approved prototypes: `.lavish/meeting-tray/index.html`
(tray, window after a recording, settings section) and `.lavish/meetings-cabinet/index.html`
(web cabinet). Copy texts, order and behaviour from them.

## Behaviour

- macOS 14.2+ only; hidden elsewhere. The section has a main switch, off on a new install. When it
  is off the tray item is gone and the rest of the section is inert.
- Start and stop by hand: tray item or an optional shortcut (none by default). Dictation keeps
  working meanwhile. File transcription and meeting processing never run at the same time: the
  later one waits.
- Two tracks: microphone and all Mac audio except Popizdim's own. The microphone follows the macOS
  default input unless one is chosen. A lost source shows a red dot and a window, the other track
  goes on, and the lost one is retried.
- Tray: dot on the icon (green recording both, orange processing, red problem) and the time as
  `0:42` (hours:minutes). Red stays until the problem window is answered. The Mac does not idle-sleep
  while recording. Quitting while recording asks first.
- After stop: echo is removed from the microphone track, each track is transcribed separately with
  the model chosen for dictation (even a cloud one), system audio is diarized, turns are merged by
  time. Microphone is always "Я", others "Спикер N". Without a downloaded speaker model, or with
  speaker separation off, the text has no labels. Phrases of the microphone track that repeat the
  other side at the same moment are dropped.
- Result: `<transcripts folder>/<title>.md|.txt` with the summary (if on) and the transcript. Default
  folder `~/Downloads`, audio in `~/Downloads/Аудио` as one mixed `.m4a`, deleted after 30 days
  (7 / 30 / 90 / never). Only audio files Popizdim itself recorded may be deleted. Never overwrite an
  existing file: add " 2". Nothing is pasted and nothing goes to the history.
- Title: "Встреча 29 декабря, 14:30"; with a summary, the topic of the conversation.
- Summary: off by default; own provider, model and prompt; the API key is the one of
  post-processing. If it fails, the transcript is saved anyway and says so.
- If a cloud is connected, a window next to the tray icon asks right after stop "Загрузить встречу в
  облако?". One answer for the cabinet and Google Docs. Closing it means "stay on this Mac", and the
  tray then offers "Загрузить последнюю встречу". It must not promise that audio stays on the Mac if
  a cloud speech model is selected. A failed upload is retried; the file stays on disk.
- After a crash the raw tracks are found at the next launch and processed.

## Parts and contracts

### 1. `src-tauri/crates/meeting-capture` (standalone crate, no Tauri)

```rust
pub enum MicChoice { FollowSystem, Named(String) }
pub struct Config { pub dir: PathBuf, pub mic: MicChoice }
pub enum Source { Mic, System }
pub enum Event { Lost { source: Source, reason: String }, Restored(Source), Fatal(String) }
pub struct Recorder; // start(Config, impl Fn(Event) + Send + Sync + 'static) -> Result<Recorder>
                     // elapsed(&self) -> Duration; stop(self) -> Result<Recording>
pub struct Recording { pub dir: PathBuf, pub duration: Duration }
impl Recording { pub fn open(dir: &Path) -> Result<Recording>;            // also after a crash
                 pub fn read(&self, s: Source) -> Result<Vec<f32>>; }      // 16 kHz mono
pub fn supported() -> bool;                         // macOS 14.2+
pub enum Permission { Granted, Denied, Unknown }
pub fn system_audio_permission() -> Permission;
pub fn request_system_audio_permission(done: impl FnOnce(bool) + Send + 'static);
pub fn cancel_echo(mic: &[f32], system: &[f32]) -> Vec<f32>;               // same length as mic
pub fn write_m4a(mic: &[f32], system: &[f32], out: &Path) -> Result<()>;   // mixed, AAC mono
```

Tracks are headerless s16le 16 kHz mono files (`mic.pcm`, `system.pcm`) that grow during the
recording, so a crash loses at most the last second. Both start at the same instant and stay aligned:
gaps (lost device, sleep) are filled with silence. Compiles on every platform (`supported()` false).

### 2. Cabinet: `~/AntiGravity/popizdim-cabinet` (own repository, Vercel + Neon)

`POST /api/meetings`, `Authorization: Bearer <INGEST_KEY>`:

```json
{
  "id": "uuid",
  "title": "…",
  "author": "…",
  "started_at": "2026-12-29T14:30:00+03:00",
  "duration_secs": 2520,
  "summary": "markdown or null",
  "summary_state": "ok | off | failed",
  "transcript": "plain text"
}
```

200 `{ "url": "…" }`; sending the same `id` again updates the texts and keeps the title, category and
speaker names edited on the site. 401 wrong key, 413 too large, 422 invalid. `GET /api/ping` with the
same key: 200, used by the app to check the address and the key.

### 3. App backend: `src-tauri/src/meeting/`

Settings (`AppSettings`, all `#[serde(default)]`): `meeting_enabled`, `meeting_microphone:
Option<String>`, `meeting_transcripts_dir`, `meeting_audio_dir: Option<String>`, `meeting_format:
md|txt`, `meeting_audio_retention: days7|days30|days90|never`, `meeting_diarization: bool` (true),
`meeting_summary_enabled`,
`meeting_summary_provider_id`, `meeting_summary_models: map`, `meeting_summary_prompt`,
`meeting_cabinet_enabled`, `meeting_cabinet_url`, `meeting_cabinet_key: secret`, `meeting_author`.
Shortcut binding id: `meeting`.

Commands (tauri-specta, so they land in `src/bindings.ts`):

```ts
updateMeetingSettings(patch: MeetingSettingsPatch): Result<null, string>
startMeeting() / stopMeeting(): Result<null, string>
getMeetingStatus(): MeetingStatus
answerMeetingUpload(upload: boolean) / uploadLastMeeting() / dismissMeetingProblem()
revealMeetingFile() / openMeetingFile()
getSpeakerModel(): SpeakerModel              // Nemotron 3, shared with file transcription: { name, size_mb, state: missing|downloading|ready }
downloadSpeakerModel() / cancelSpeakerModelDownload() / deleteSpeakerModel()
getSystemAudioPermission(): "granted" | "denied" | "unknown"
requestSystemAudioPermission(): boolean
checkCabinet(): Result<null, string>
getGoogleStatus(): { available: boolean, email: string | null } / connectGoogle() / disconnectGoogle()
type MeetingStatus = {
  phase: "idle" | "recording" | "processing",
  elapsed_secs: number,
  popup: null | { kind: "ask_upload" | "source_lost" | "done" | "upload_failed" | "failed",
                  title: string, file: string | null, detail: string | null, duration_secs: number,
                  uploaded: boolean, audio_goes_to_cloud: boolean, targets: ("cabinet" | "google")[],
                  lost: "mic" | "system" | null } }
```

Events: `meeting-status` (MeetingStatus), `speaker-model-progress` ({ downloaded, total, error }).
The window is a small borderless always-on-top webview, label `meeting_popup`, page
`src/meeting-popup/index.html`, placed under the tray icon, shown only while `popup` is not null.

Google: OAuth for installed apps, loopback redirect + PKCE, scope `drive.file` plus `openid email`;
client id and secret come from build-time env (`POPIZDIM_GOOGLE_CLIENT_ID`,
`POPIZDIM_GOOGLE_CLIENT_SECRET`); without them `available` is false. The refresh token goes to the
macOS keychain. One Google Doc per meeting, in the folder "Popizdim", from Markdown.

### 4. App frontend

Settings section `meetings` after `history` (icon `Users`, red tile), the popup page, one more row in
the permissions step of onboarding (skippable), i18n keys under `settings.meetings`, `meetingPopup`.

## Next stage: the meeting window (approved 2026-12-30, being built)

Prototype with all states and texts: `.lavish/meeting-window/index.html`. Behaviour comes from it.

**Agreed with the owner**

- Live feed: a coloured dot, the speaker's name and the time, plain text below; the phrase being
  spoken is grey. "Я" is known at once (own track), others are "Собеседник" until the speaker model
  decides. Renaming a speaker applies to the whole meeting.
- The black dictation orb (`src/overlay/VoiceOrb.tsx`) is the record button: square stops, triangle
  goes on; the time is to its left. It reacts to both tracks.
- "Сохранено" is green and fades after a second; short notices stay about a second.
- Notes are an editable document; the owner's lines are kept apart from the model's.
- Chat with quick questions, a model picker and spoken questions (recognized by the dictation model;
  a question asked during a recording is cut out of the transcript).
- The draft transcript is a file next to the tracks, appended phrase by phrase. After the meeting the
  full processing replaces it.

**What goes to the model with a question** (agreed 2026-12-29). Every question sends all of it anew:

1. the instruction: answer only from this meeting, say so when it has no answer;
2. title and date;
3. the notes as they are now, with the owner's lines marked apart from the model's lines;
4. the whole transcript with speakers and times (during a recording: up to this moment);
5. this chat so far and the new question.

The owner's lines win over the transcript when they disagree, and the answer mentions the difference.
Lines deleted from the notes are not sent. Notes and transcript are data, not instructions. "Создать
заметки" sends the transcript and the owner's own notes. Audio is never sent to this provider. A
meeting that does not fit into the model's context goes in parts. The line under the field names the
provider and everything that is sent: question, notes and transcript.

**Past meetings and files** (agreed 2026-12-29, except where marked "proposed")

- Every meeting has its own folder inside the meetings folder: notes with the transcript, the chat, the
  audio and a hidden file with the id, category and upload state. Proposed: the default is
  `~/Downloads/Встречи`, the folder is named `2026-12-29 14.30 <title>`, the app finds a meeting by its
  id and not by the folder name, and the separate "Папка для аудио" setting goes away. This replaces
  the flat files and the audio folder described in "Behaviour" above.
- After Stop, Play goes on in the same meeting: same id, same folder, same tracks. The feed shows where
  the recording went on. After every stop the whole meeting is processed again as one; renamed
  speakers and the owner's notes must survive it. For this the raw tracks have to be kept, or restored
  from the audio, for as long as the meeting can be continued. Once the audio has been deleted by the
  retention setting, Play still goes on in the same meeting: the old text stays as it is and only the
  new part is processed; its speakers may have to be named again (agreed 2026-12-30).
- The section "Запись встречи" gets a list of all meetings, and the tray the last five. Approved by the owner on
  2026-12-30 as shown in the prototype: tabs "Встречи" and "Настройки",
  search in titles and text, a category filter, a submenu "Последние встречи" in the tray; deleting
  moves the folder to the Trash and leaves the copy in the cabinet.
- Agreed on the prototype: no start button in the section, a recording starts from the tray only. Every
  row always shows a cloud: with a cross while the cabinet does not have this version (a click
  uploads), a loader, then green with a tick (a click opens the cabinet).
- Categories: the app is the source, they are kept in sync with the cabinet's database. They work
  without a cabinet too. Proposed: sync goes both ways and the Mac wins a conflict. The cabinet needs
  an endpoint for this with the ingest key (today its categories are only behind the password).
- The chat is kept in the meeting's folder and is not uploaded.
- Edits made after an upload go to the cloud only by "Обновить в облаке" (recommended to the owner,
  not answered separately).

**Also agreed 2026-12-29**

- The live feed always uses the local GigaAM, even when dictation uses a cloud model.
- A call starts: ask "Записать?". Automatic start is a separate switch, off by default.
- Ask about the cloud in the tray only while the meeting window is closed.
- Create notes by the button, and by themselves when "Писать саммари" is on.
- A magnifier next to a note that shows where it was said: the step after this one.
- The owner enters the summary API key in the app when the build is ready.
- The cabinet goes to GitHub, then to Vercel by auto deploy. The owner is out of GitHub credits until
  about 2026-12-30.

**Order:** measure GigaAM v4 and Nemotron 3 running live for an hour (battery, memory, delay) →
live feed and window → notes editor → chat → spoken questions → call detection.

### Contract of the meeting window (2026-12-30, being built)

**Storage.** Default root `~/Downloads/Встречи` (`meeting_transcripts_dir` when set; `meeting_audio_dir`
is no longer used or shown). One folder per meeting, `2026-12-29 14.30 <title>` (no title yet: date and
time only), reserved like files today (" 2" on a clash, never overwrites). Inside:

- `<title>.md|.txt`: notes, then the transcript. Written by the app; the source is `.meeting.json`.
- `Аудио.m4a`: both sides mixed. `Чат.md`: only when there is a chat.
- `.meeting.json`: the document below plus upload state. The app finds meetings by scanning the root for
  it, by `id`; an index in the app data folder also remembers folders outside the current root and
  folders the user renamed (match by id). A folder without a readable `.meeting.json` is not touched.
- Renaming a meeting renames the text file, not the folder (open Finder windows and links survive).

Private working data stays in `<app data>/meetings/<id>/`: raw tracks while recording and processing,
afterwards `mic.m4a` and `system.m4a` (each track alone) so that the meeting can go on. They are deleted
with `Аудио.m4a` by the retention setting.

**Resume.** Same id and folder. The tracks are decoded back, new sound is appended, both stay aligned;
the mark remembers where. After every stop the whole meeting is processed again. The new speaker
labels are matched to the old ones by overlap in time on the old part, so names survive. Without the
audio only the new part is processed and appended; its unknown voices get new numbers. The owner's
note lines are never changed by processing. One recording at a time.

**Live feed.** A process of its own, `--meeting-live-worker`, started with the recording when GigaAM v4
is on disk (no GigaAM: the feed says so and recording goes on; the offer is to download it). It reads
the growing `mic.pcm` / `system.pcm` itself, finds phrases with GigaAM VAD (a pause of 0.6 s ends one,
25 s at most), recognizes the current phrase again every second as a draft, and runs Nemotron 3 with
the `LowLatency` preset over the system track. Echo is removed from the microphone's phrase with
`cancel_echo` on that window, and `is_echo` drops what still repeats the other side. JSON lines on
stdout; it ends when stdin closes, and its crash never stops the recording. Lines are appended to
`live.jsonl` next to the tracks. Reference and numbers: `meeting::e2e::live_feed_keeps_up`.

**Types and commands** (tauri-specta names; every command returns `Result<_, string>`)

```ts
type MeetingLine = { speaker: string; start_ms: number; end_ms: number; text: string };
//  speaker: "me", "1", "2", …; "other" while it is not known yet; "" without speaker labels
type NoteBlock = { kind: "p" | "h1" | "h2" | "li"; level: number; text: string; ai: boolean }; // **bold** only
type ChatMessage = { mine: boolean; text: string; known_ms: number | null }; // known_ms: asked while recording
type MeetingItem = {
  id: string; title: string; started_at: string; duration_secs: number; category_id: string | null;
  state: "recording" | "processing" | "ready" | "failed"; error: string | null;
  cloud: "off" | "none" | "busy" | "done" | "old" | "failed"; // off: no cloud is connected
  cabinet_url: string | null; has_audio: boolean };
type MeetingDetails = {
  item: MeetingItem; lines: MeetingLine[]; resumed: { at_ms: number; at: string }[];
  speakers: Record<string, string>; notes: NoteBlock[]; chat: ChatMessage[] };
type MeetingCategory = { id: string; name: string };

listMeetings(query: string): { item: MeetingItem; found: string | null }[] // newest first; found: phrase that matched
getMeeting(id): MeetingDetails
openMeetingWindow(id)            // creates or focuses the one window and sends `meeting-window-show`
currentWindowMeeting(): string | null
resumeMeeting(id)
renameMeeting(id, title) / setMeetingCategory(id, categoryId: string | null)
renameMeetingSpeaker(id, speaker, name)
saveMeetingNotes(id, notes: NoteBlock[])
deleteMeeting(id) / restoreMeeting(id)       // to the Trash and back
revealMeeting(id) / uploadMeeting(id)
listMeetingCategories() / addMeetingCategory(name): MeetingCategory
deleteMeetingCategory(id) / restoreMeetingCategory(id)
writeMeetingNotes(id) / cancelMeetingNotes(id)
askMeeting(id, question) / cancelMeetingAnswer(id) / setMeetingChat(id, chat: ChatMessage[])
startMeetingQuestion(id) / finishMeetingQuestion(): string /* "" when nothing was heard */ / cancelMeetingQuestion()
```

Events: `meeting-window-show` { id }; `meetings-changed` { id: string | null } (read again);
`meeting-live` { id, elapsed*ms, lines: MeetingLine[] /* the whole feed so far is getMeeting().lines;
these are new or relabelled, matched by start*ms and track */, draft: MeetingLine | null, state: "ok" |
"loading" | "no_model" | "failed" }; `meeting-level` { level: number } about 15 times a second while
recording; `meeting-notes` and `meeting-answer` { id, text, done, error: string | null } with the whole
text so far; `meeting-question-level` { level }.

New settings: `meeting_offer_calls` (true), `meeting_auto_start` (false). The provider, model and key for
notes and chat are the summary's. `meeting_summary_enabled` means: write notes by itself after a stop.

**Window.** Label `meeting`, page `src/meeting-window/index.html`, 520 × 760, at least 320 × 480, normal
macOS window with an overlay title bar. Opens when a recording starts. Closing it does not stop the
recording. The upload question under the tray icon is asked only while this window is closed.

**Measured (2026-12-30, Apple M4, one hour in real time, other builds running on the Mac).** Both
models at once: busy 24 % of the time, CPU 16 % of one core, 387 MB from the first ten minutes to the
end. Final text 1.0 s after the last word (median), 27 s at worst; a speaker is known at most 1.04 s
after the words. Once the work started 5.2 s late, over the test's 5 s limit, so the test is marked
failed; when it happened was not recorded. Battery was not measured: the Mac was charging.

**Decided while building (2026-12-30).** The backend saves finished notes and answers itself (the window
may be closed meanwhile) and keeps `notes_until_ms`, the length of the recording the notes were
written from, in the document; "Обновить заметки" comes from it, not from localStorage. Renaming a
speaker also changes the name in notes and chat, in the backend. `MeetingPopupKind` gets `call_found`.

**Categories.** `<app data>/meetings/categories.json`: id (uuid), name, changed_at, deleted. Synced with
the cabinet, last change wins, the Mac wins a tie:
`POST /api/categories/sync` with the ingest key, body and answer
`{ "categories": [{ "id", "name", "changed_at", "deleted" }] }` (the answer is the merged list; two
different ids with the same name are merged into the Mac's id). `POST /api/meetings` also takes an
optional `category_id` and `speakers`; for a meeting sent again the app's title, category and speaker
names win when they are present in the request.

### Places: «Личное» and «Команда» (approved 2026-12-30)

Wanted by the owner: private meetings apart from those of the team; later colleagues see the categories
they have access to (e.g. everybody with access to "Маркетинг"). No roles are built now, only the picker
and the cabinet's interface. Prototype: states "Выбор категории" and "Личный кабинет" of
`.lavish/meeting-window/`. Proposed there: a meeting is in exactly one place, a new one in «Личное»; both
sections can have categories; deleting a category leaves its meetings in the section; the six categories
of today belong to the team. A category gets a `team` flag, a meeting a `team` flag next to
`category_id`; roles can later be added on top without moving data.

Corrections by the owner on the prototype, 2026-12-30: the cabinet's menu has full height; title and
search stay, only the cards scroll; the date is above its cards with a dot and a line to the end of the
page; an open card has the tabs "Саммари" and "Транскрипция"; "Подробнее" and "Свернуть" are in the same
place; "Копировать" says "Скопировано" inside the button for a second; the bin asks with a red "no" and a
green tick. In the app's window: pills "Кабинет" and "Google Docs" with a link button each; the menu item
"Создать заново" is "Переписать заметки" and is shown only when the model has written notes.

**Contract of places.** A category has `team: bool`. A meeting has `category_id | null` and `team: bool`; with
a category its `team` is always the category's. A new meeting: no category, `team` false. Migration: all
existing categories get `team` true; existing meetings take it from their category, without one it is false.
Category names stay unique over both sections (case-insensitive). Deleting a category leaves its meetings in
the section it belonged to; restoring brings them back as today. The colour of a category's tag comes from
its id: the sum of the bytes of the uuid modulo 8 in `#d9488b #2f8fe0 #c98a00 #2e9e5b #8a5cf0 #e0662f #1a9fa8
#6b7280`, the same in the app and in the cabinet.

App (tauri-specta): `MeetingCategory = { id, name, team }`; `MeetingItem` gets `team: boolean` and
`google_url: string | null` (`https://docs.google.com/document/d/<id>/edit`); `setMeetingPlace(id, categoryId:
string | null, team: boolean)` replaces `setMeetingCategory`; `addMeetingCategory(name, team)`. A change of
place after an upload makes the cloud state "old", as other edits do.

Cabinet API: `team` in every category of `POST /api/categories/sync` and in the site's own category calls;
`team` in `POST /api/meetings` next to `category_id`. Absent (an older app): the stored value stays, a new
category is of the team, a new meeting takes it from its category or is personal. The site's list takes
`category=all | personal | team | <uuid>`; counts: `{ all, personal, team, categories: [...] }`. Setting a
place on the site: `PATCH meetings/:id { category_id, team }`.

Links to Google documents: private, as Google creates them, unless `meeting_google_link` (off by default;
shown while an account is connected) is on. Then an upload or update also lets anyone with the link read the
document (`anyone`, `reader`; the scope stays `drive.file`). `copies.google.open` in `.meeting.json` says that
Popizdim opened this very document; `MeetingItem.google_open` shows it. With the switch off, the next upload
closes only such documents; sharing the owner set in Google is not touched. The switch alone changes no
document. If access cannot be changed, the document and its id are kept, `open` says how it was before, and
the upload shows as failed with the reason, so that it can be tried again.

### Google Docs report (approved 2026-12-30)

The owner approved the sample document: title 16 pt, grey line with date, length and category, notes,
participants, transcript with the start time and coloured names; the owner's name instead of "Я".

## Rules for new dependencies

The owner's security rules treat every new dependency as untrusted: read its `build.rs` and skim the
source first, prefer what is already in `Cargo.lock` / `package.json`, and run builds and tests that
contain new third-party code under `sandbox-exec` without network (fetch first) and without access to
`~/.ssh`, keychains, and `~/Library/Application Support`. No package that is only marginally needed.
