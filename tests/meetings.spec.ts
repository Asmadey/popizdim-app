import { expect, test, type Page } from "@playwright/test";
import { mkdtempSync, rmSync } from "fs";
import { tmpdir } from "os";
import { join, resolve } from "path";

// Runs in the system's Chrome: channel=chrome needs no browser download.
test.use({
  channel: "chrome",
  locale: "ru-RU",
  timezoneId: "Europe/Moscow",
  // About 19 seconds after its start Chrome runs the GoogleUpdater of the home
  // folder. That process inherits Chrome's output and outlives it, and
  // Playwright waits for the end of the output: up to 30 seconds after the last
  // test. In a home folder of its own there is no updater to run.
  launchOptions: [
    // eslint-disable-next-line no-empty-pattern
    async ({}, use) => {
      const home = mkdtempSync(join(tmpdir(), "popizdim-test-"));
      await use({ env: { ...process.env, HOME: home } as never });
      rmSync(home, { recursive: true, force: true, maxRetries: 5 });
    },
    { scope: "worker" },
  ],
});

declare global {
  interface Window {
    __MOCK_OPTIONS__?: unknown;
    mock: {
      state: any; // eslint-disable-line
      log: [string, unknown][];
      emit: (event: string, payload: unknown) => void;
      /** Changes a meeting without the page having asked for it. */
      edit: (id: string, change: (meeting: any) => void) => void; // eslint-disable-line
      called: (name: string) => any[]; // eslint-disable-line
    };
  }
}

const SHOTS = process.env.MEETING_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

const errors: string[] = [];
const start = async (
  page: Page,
  path: string,
  options: Record<string, unknown>,
  size = { width: 520, height: 760 },
) => {
  errors.length = 0;
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => {
    if (
      message.type() === "error" &&
      !message.location().url.endsWith("/favicon.ico")
    )
      errors.push(message.text());
  });
  await page.setViewportSize(size);
  await page.clock.install({ time: new Date("2026-12-29T14:32:00+03:00") });
  await page.addInitScript((o) => (window.__MOCK_OPTIONS__ = o), options);
  await page.addInitScript({ path: resolve("tests/tauriMock.js") });
  await page.goto(path);
};
const meeting = async (page: Page, options: Record<string, unknown>) => {
  await start(
    page,
    "/src/meeting-window/index.html",
    options,
    options.size as undefined,
  );
  await expect(page.locator("#title")).toBeVisible();
};
const list = async (page: Page, options: Record<string, unknown> = {}) => {
  await start(
    page,
    "/",
    options,
    (options.size as undefined) ?? { width: 790, height: 592 },
  );
  await page.getByText("Запись встречи", { exact: true }).click();
  await expect(page.getByRole("tab", { name: "Встречи" })).toBeVisible();
};
const called = (page: Page, name: string) =>
  page.evaluate((n) => window.mock.called(n), name);
const live = (page: Page, extra: Record<string, unknown>) =>
  page.evaluate(
    (e) =>
      window.mock.emit("meeting-live", {
        id: "main",
        elapsed_ms: 136000,
        lines: [],
        draft: null,
        state: "ok",
        ...e,
      }),
    extra,
  );
/** The notes as the backend has them. */
const stored = (page: Page) =>
  page.evaluate(() => window.mock.state.meetings[0].notes);
const texts = async (page: Page): Promise<string[]> =>
  (await stored(page)).map((note: { text: string }) => note.text);
const caretAtEnd = async (page: Page, line: number) => {
  const block = page.locator("#editor > div").nth(line);
  await block.click();
  // The End key stops at the end of the row, and a line may have several.
  await block.evaluate((node) => {
    const selection = getSelection()!;
    selection.selectAllChildren(node);
    selection.collapseToEnd();
  });
};
const DRAFT = {
  speaker: "other",
  start_ms: 135000,
  end_ms: 137000,
  text: "Я согласую. Цены ещё обсуждаем, к девятому",
};

test.afterEach(() => expect(errors).toEqual([]));

test("recording: live feed, draft, stop, processing", async ({ page }) => {
  await meeting(page, { scene: "rec" });
  await expect(page.getByRole("tab", { name: "Транскрипция" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await live(page, { draft: DRAFT });
  await page.evaluate(() => {
    setInterval(() => window.mock.emit("meeting-level", { level: 0.8 }), 66);
  });
  await expect(page.locator(".say.draft")).toContainText("Собеседник");
  await page.waitForTimeout(500);
  await shot(page, "rec");
  // The draft becomes a line of the second speaker, then gets relabelled.
  await live(page, { lines: [{ ...DRAFT, speaker: "2" }] });
  await expect(page.locator(".say")).toHaveCount(6);
  await live(page, { lines: [{ ...DRAFT, speaker: "1" }] });
  await expect(page.locator(".say")).toHaveCount(6);
  await expect(page.locator(".say").last()).toContainText("Спикер 1");
  await page.getByRole("button", { name: "Остановить запись" }).click();
  await expect(page.getByText("Уточняем текст…")).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Создать заметки" }),
  ).toBeFocused();
  await shot(page, "processing");
  await expect(page.getByText("Уточняем текст…")).toBeHidden();
  expect(await called(page, "stop_meeting")).toHaveLength(1);
});

test("feed: scrolling up releases the end", async ({ page }) => {
  await meeting(page, { scene: "rec", size: { width: 520, height: 480 } });
  await page.locator("#feed").hover();
  const end = page.getByRole("button", { name: "К последней реплике" });
  await expect(async () => {
    await page.mouse.wheel(0, -200);
    await expect(end).toBeVisible({ timeout: 500 });
  }).toPass();
  await shot(page, "toend");
  await end.click();
  await expect(end).toBeHidden();
});

test("feed: no model, loading and failure", async ({ page }) => {
  const model = {
    id: "x/gigaam-v4-e2e",
    name: "GigaAM v4",
    is_downloaded: false,
    is_downloading: false,
  };
  await meeting(page, { scene: "rec", models: [model] });
  await live(page, { state: "no_model" });
  await page.getByRole("button", { name: "Скачать модель" }).click();
  expect(await called(page, "download_model")).toEqual([{ modelId: model.id }]);
  await shot(page, "nomodel");
  await live(page, { state: "failed" });
  await expect(
    page.getByText("показать текст сразу не получается"),
  ).toBeVisible();
});

test("resume: mark in the feed, notes can be updated", async ({ page }) => {
  await meeting(page, { scene: "ready" });
  await expect(
    page.getByRole("button", { name: /(Создать|Обновить) заметки/ }),
  ).toHaveCount(0);
  await page.getByRole("button", { name: "Продолжить запись" }).click();
  await expect(page.getByText("Запись продолжена в 15:12")).toBeVisible();
  await expect(page.locator(".timer")).toHaveText(/^8:2/);
  // How far the notes go is a part of the meeting, not of this window.
  expect(
    await page.evaluate(() => Object.keys(localStorage).join()),
  ).not.toContain("meeting-notes");
  await shot(page, "resumed");
  await page.getByRole("button", { name: "Остановить запись" }).click();
  await expect(
    page.getByRole("button", { name: "Обновить заметки" }),
  ).toBeVisible();
});

test("renaming a speaker applies everywhere", async ({ page }) => {
  await meeting(page, { scene: "ready" });
  await page.getByRole("tab", { name: "Транскрипция" }).click();
  await page.getByRole("button", { name: "Спикер 1" }).first().click();
  await expect(page.getByLabel("Имя спикера")).toBeFocused();
  await shot(page, "rename");
  await page.keyboard.type("Марина");
  await page.keyboard.press("Enter");
  await expect(
    page.getByText("«Спикер 1» теперь «Марина» во всей встрече"),
  ).toBeVisible();
  await expect(page.getByRole("button", { name: "Спикер 1" })).toHaveCount(0);
  await page.getByRole("tab", { name: "Заметки" }).click();
  await expect(page.locator("#editor")).toContainText("Марина — собрать");
  await expect(page.getByText("Сохранено")).toHaveCSS("opacity", "1");
  // The backend did it: nothing is written a second time.
  await page.waitForTimeout(800);
  expect(await called(page, "save_meeting_notes")).toHaveLength(0);
  expect(await called(page, "set_meeting_chat")).toHaveLength(0);
});

test("notes: write, stop, keep the owner's lines", async ({ page }) => {
  await meeting(page, { scene: "stopped" });
  await page.getByRole("tab", { name: "Транскрипция" }).click();
  await shot(page, "stopped");
  await page.getByRole("button", { name: "Создать заметки" }).click();
  await expect(page.getByText("Пишу заметки…")).toBeVisible();
  await expect(page.locator("#editor")).toContainText("Решения");
  await shot(page, "writing");
  await expect(page.getByText("Пишу заметки…")).toBeHidden();
  await expect(page.locator("#title")).toHaveValue("Запуск нового сайта");
  await page.waitForTimeout(800);
  expect(await called(page, "save_meeting_notes")).toHaveLength(0);
  const notes = await stored(page);
  expect(notes.slice(0, 3).map((n: { ai: boolean }) => n.ai)).toEqual([
    false,
    false,
    true,
  ]);
  expect(notes).toHaveLength(21);
  await page.waitForTimeout(2000);
  await page.locator("#notes").evaluate((n) => (n.scrollTop = 0));
  await shot(page, "ready");
  await expect(
    page.getByRole("button", { name: "Загрузить в облако" }),
  ).toBeVisible();
});

test("notes: the model fails half way, then works", async ({ page }) => {
  await meeting(page, { scene: "stopped", fail: { notes: true } });
  await page.getByRole("button", { name: "Создать заметки" }).click();
  await expect(page.getByText("Модель не ответила")).toBeVisible();
  await page.waitForTimeout(500);
  await shot(page, "failed");
  await page.getByRole("button", { name: "Повторить" }).click();
  await expect(page.locator("#editor")).toContainText("созвон на 15 минут");
  // The half-written attempt is gone.
  await expect(page.locator("#editor > [data-t=h2]")).toHaveCount(4);
});

test("notes: stopping keeps what is written", async ({ page }) => {
  await meeting(page, { scene: "stopped", pace: 200 });
  await page.getByRole("button", { name: "Создать заметки" }).click();
  await expect(page.locator("#editor")).toContainText("Главное");
  await page.getByRole("button", { name: "Остановить" }).click();
  await expect(page.locator("#editor")).toHaveAttribute(
    "contenteditable",
    "true",
  );
  await expect(page.locator("#editor")).toContainText("Главное");
  expect(await called(page, "cancel_meeting_notes")).toHaveLength(1);
});

test("no key: card, settings, chat", async ({ page }) => {
  await meeting(page, { scene: "stopped", noKey: true });
  const upload = page.getByRole("button", { name: "Загрузить в облако" });
  await expect(upload).toHaveCount(0);
  await page.getByRole("button", { name: "Создать заметки" }).click();
  await expect(page.getByText("Нужен API-ключ OpenAI")).toBeVisible();
  // Without a model the meeting can still go to the cloud.
  await expect(upload).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Открыть настройки" }),
  ).toBeFocused();
  await shot(page, "nokey");
  await page.getByRole("button", { name: "Открыть настройки" }).click();
  await expect
    .poll(() => called(page, "show_main_window_command"))
    .toHaveLength(1);
  await page
    .getByRole("textbox", { name: "Спросите о встрече" })
    .fill("Когда?");
  await page.keyboard.press("Enter");
  await expect(page.getByText("выберите другую модель.")).toBeVisible();
  await expect(
    page.getByRole("textbox", { name: "Спросите о встрече" }),
  ).toHaveValue("Когда?");
  await shot(page, "nokey-chat");
  // The key was added in the other window.
  await page.evaluate(() => {
    window.mock.state.settings.post_process_api_keys = { openai: "test" };
    window.dispatchEvent(new Event("focus"));
  });
  await expect(page.getByText("Нужен API-ключ OpenAI")).toHaveCount(0);
});

test("editor: marks, nesting, undo, paste, bold", async ({ page }) => {
  await meeting(page, { scene: "stopped" });
  const editor = page.locator("#editor");
  await editor.click({ position: { x: 100, y: 200 } });
  await page.keyboard.press("Enter");
  await page.keyboard.press("Enter"); // an empty item becomes a paragraph
  await page.keyboard.type("## Итог");
  await page.keyboard.press("Enter");
  await page.keyboard.type("- один");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Tab");
  await page.keyboard.type("два");
  const saved = async () => {
    await page.waitForTimeout(800);
    const { notes } = (await called(page, "save_meeting_notes")).at(-1);
    return notes
      .slice(2)
      .map(
        (n: { kind: string; level: number; text: string }) =>
          `${n.kind}${n.level} ${n.text}`,
      );
  };
  expect(await saved()).toEqual(["h20 Итог", "li0 один", "li1 два"]);
  await page.keyboard.press("Meta+a");
  await page.keyboard.press("ArrowRight");
  await page.evaluate(() => {
    const data = new DataTransfer();
    data.setData("text/plain", "<b>x</b>\nстрока");
    document.getElementById("editor")!.dispatchEvent(
      new ClipboardEvent("paste", {
        clipboardData: data,
        bubbles: true,
        cancelable: true,
      }),
    );
  });
  expect(await saved()).toEqual([
    "h20 Итог",
    "li0 один",
    "li1 два<b>x</b>",
    "li1 строка",
  ]);
  await expect(page.locator("#editor b")).toHaveCount(0);
  await page.keyboard.press("Meta+z");
  expect(await saved()).toEqual(["h20 Итог", "li0 один", "li1 два"]);
  await page.keyboard.press("Shift+Meta+ArrowLeft");
  await page.keyboard.press("Meta+b");
  expect((await saved()).at(-1)).toBe("li1 **два**");
  await page.keyboard.press("Meta+ArrowLeft");
  await page.keyboard.press("Backspace");
  expect((await saved()).at(-1)).toBe("li0 **два**");
});

test("editor: an edited line of the model becomes the owner's", async ({
  page,
}) => {
  await meeting(page, { scene: "ready" });
  await page.locator("#editor > [data-ai]").nth(1).click();
  await page.keyboard.press("End");
  await page.keyboard.type("!");
  await expect(page.locator("#editor > [data-ai]")).toHaveCount(18);
});

test("chat: quick question, answer, insert, new chat", async ({ page }) => {
  await meeting(page, { scene: "ready", heard: "Какие есть риски?" });
  const field = page.getByRole("textbox", { name: "Спросите о встрече" });
  await field.click();
  await page.waitForTimeout(200);
  await shot(page, "chat");
  await page.getByRole("button", { name: "Выпиши мои задачи" }).click();
  await expect(page.getByText("Думаю…")).toBeVisible();
  await expect(page.getByRole("button", { name: "Копировать" })).toBeVisible();
  await expect(field).toBeFocused();
  await page.waitForTimeout(400);
  await shot(page, "answer");
  await page.getByRole("button", { name: /^Модель/ }).click();
  await expect(page.getByRole("dialog").getByText("glm-5.2")).toBeVisible();
  await shot(page, "model");
  await page.getByRole("dialog").getByText("glm-5.2").click();
  await expect(page.getByText("уйдут в Ollama")).toBeVisible();
  await page.getByRole("button", { name: "Спросить голосом" }).click();
  await page.waitForTimeout(1500);
  await shot(page, "voice");
  await page.getByRole("button", { name: "Отправить" }).click();
  await expect(page.getByText("Распознаю…")).toBeVisible();
  await expect(page.locator(".mine").last()).toHaveText("Какие есть риски?");
  await expect(
    page.getByRole("button", { name: "Вставить в заметки" }),
  ).toHaveCount(2);
  await page.getByRole("button", { name: "Вставить в заметки" }).last().click();
  await expect(page.getByText("Ответ вставлен в конец заметок")).toBeVisible();
  await expect(page.locator("#editor > div").last()).toContainText(
    "Собрать всех",
  );
  await field.click();
  await page.getByRole("button", { name: "Новый чат" }).click();
  await expect(page.locator(".mine")).toHaveCount(0);
  await page.getByRole("button", { name: "Вернуть", exact: true }).click();
  await expect(page.locator(".mine")).toHaveCount(2);
  await page.getByRole("button", { name: "Увеличить чат" }).click();
  await shot(page, "chat-big");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("log")).toHaveCount(0);
});

test("chat: failure keeps the question, silence is said", async ({ page }) => {
  await meeting(page, { scene: "rec", fail: { answer: true }, heard: "" });
  const field = page.getByRole("textbox", { name: "Спросите о встрече" });
  await field.fill("Что решили?");
  await page.keyboard.press("Enter");
  await expect(
    page.getByText("Модель не ответила. Вопрос сохранён."),
  ).toBeVisible();
  await page.getByRole("button", { name: "Повторить" }).click();
  await expect(page.getByText(/Знаю разговор до 2:/)).toBeVisible();
  await expect(page.locator(".mine")).toHaveCount(1);
  await page.getByRole("button", { name: "Спросить голосом" }).click();
  await expect(
    page.getByText("Вопрос не попадёт в транскрипцию."),
  ).toBeVisible();
  await page.getByRole("button", { name: "Отправить" }).click();
  await expect(
    page.getByText("Ничего не слышно. Попробуйте ещё раз."),
  ).toBeVisible();
  await shot(page, "unheard");
  await page.getByRole("button", { name: "Спросить голосом" }).click();
  await page.keyboard.press("Escape");
  expect(await called(page, "cancel_meeting_question")).toHaveLength(1);
  await expect(field).toBeFocused();
});

test("chat: the backend saves the answer, a stopped one too", async ({
  page,
}) => {
  await meeting(page, { scene: "ready", pace: 300 });
  const field = page.getByRole("textbox", { name: "Спросите о встрече" });
  await field.fill("Что мне сделать?");
  await page.keyboard.press("Enter");
  await expect(page.locator(".reply")).toContainText("Проверить");
  await page.getByRole("button", { name: "Остановить ответ" }).click();
  await expect(page.getByRole("button", { name: "Копировать" })).toBeVisible();
  await expect(page.locator(".mine")).toHaveText(["Что мне сделать?"]);
  const chat = await page.evaluate(() => window.mock.state.meetings[0].chat);
  expect(chat).toHaveLength(2);
  expect(chat[1].text).toContain("Проверить");
  expect(await called(page, "set_meeting_chat")).toHaveLength(0);
  // Stopped before the first word: the question stays.
  await field.fill("А когда?");
  await page.keyboard.press("Enter");
  await expect(page.getByText("Думаю…")).toBeVisible();
  await page.getByRole("button", { name: "Остановить ответ" }).click();
  await expect(page.getByText("Думаю…")).toHaveCount(0);
  await expect(page.locator(".mine")).toHaveText([
    "Что мне сделать?",
    "А когда?",
  ]);
});

test("a new chat gives up the answer on its way", async ({ page }) => {
  await meeting(page, { scene: "ready", pace: 300 });
  const field = page.getByRole("textbox", { name: "Спросите о встрече" });
  await field.fill("Первый вопрос");
  await page.keyboard.press("Enter");
  await expect(page.locator(".reply")).toContainText("Проверить");
  await page.getByRole("button", { name: "Новый чат" }).click();
  await expect(page.locator(".mine")).toHaveCount(0);
  await field.fill("Второй вопрос");
  await page.keyboard.press("Enter");
  await expect(page.locator(".mine")).toHaveText(["Второй вопрос"]);
  await expect(page.getByText("Думаю…")).toBeVisible();
});

/* ---------- The backend's news against the owner's typing ---------- */

test("race: own saves never reload the text over the caret", async ({
  page,
}) => {
  await meeting(page, { scene: "stopped" });
  // Every "read again" answers late, with what was there when it was asked.
  await page.evaluate(() => (window.mock.state.slow.get_meeting = 250));
  await page.evaluate(() => {
    const first = document.querySelector("#editor > div")!;
    (window as any).firstLine = first; // eslint-disable-line
  });
  await caretAtEnd(page, 0);
  const text =
    " и ещё о многом другом, что приходит в голову по ходу разговора";
  await page.keyboard.type(text, { delay: 45 });
  await expect(page.locator("#editor > div").first()).toHaveText(
    `Спросить про тарифы${text}`,
  );
  await expect
    .poll(async () => (await texts(page))[0])
    .toBe(`Спросить про тарифы${text}`);
  await page.waitForTimeout(700);
  // Pauses in typing: the caret must still be where it was.
  await page.keyboard.type("!");
  await expect(page.locator("#editor > div").first()).toHaveText(
    `Спросить про тарифы${text}!`,
  );
  expect(
    await page.evaluate(
      () =>
        (window as any).firstLine === // eslint-disable-line
        document.querySelector("#editor > div"),
    ),
  ).toBe(true);
});

test("race: typing again while the last save is on its way", async ({
  page,
}) => {
  await meeting(page, { scene: "stopped" });
  await page.evaluate(() => (window.mock.state.slow.save_meeting_notes = 500));
  await caretAtEnd(page, 0);
  await page.keyboard.type(" раз");
  await expect
    .poll(() => called(page, "save_meeting_notes").then((all) => all.length))
    .toBe(1);
  await page.keyboard.type(" два");
  await expect
    .poll(async () => (await texts(page))[0])
    .toBe("Спросить про тарифы раз два");
  await page.waitForTimeout(900);
  await expect(page.locator("#editor > div").first()).toHaveText(
    "Спросить про тарифы раз два",
  );
});

test("race: a line from the backend joins the one being typed", async ({
  page,
}) => {
  await meeting(page, { scene: "ready" });
  await caretAtEnd(page, 0);
  await page.keyboard.type(" и скидки");
  // The same moment: another line changes, one goes, one comes.
  await page.evaluate(() =>
    window.mock.edit("main", ({ notes }) => {
      notes[3].text = "Сайт запускаем 16 января";
      notes.splice(1, 1);
      notes.push({ kind: "li", level: 0, text: "Новое дело", ai: true });
    }),
  );
  await expect(page.locator("#editor")).toContainText("Новое дело");
  await page.keyboard.type(" тоже");
  const editor = page.locator("#editor > div");
  await expect(editor.first()).toHaveText("Спросить про тарифы и скидки тоже");
  await expect(page.locator("#editor")).toContainText("16 января");
  await expect(page.locator("#editor")).not.toContainText("точно в январе");
  await expect
    .poll(async () => (await texts(page))[0])
    .toBe("Спросить про тарифы и скидки тоже");
  const saved = await texts(page);
  expect(saved).toHaveLength(21);
  expect(saved).toContain("Сайт запускаем 16 января");
  expect(saved.at(-1)).toBe("Новое дело");
});

test("race: a name changes in the line being typed", async ({ page }) => {
  await meeting(page, { scene: "ready" });
  const line = page.locator("#editor > div", { hasText: "собрать список" });
  await caretAtEnd(page, 16);
  await page.keyboard.type(" и отдать");
  await page.evaluate(() =>
    window.mock.edit("main", (meeting) => {
      meeting.speakers["1"] = "Марина";
      for (const note of meeting.notes)
        note.text = note.text.replace("Спикер 1", "Марина");
    }),
  );
  await expect(line).toContainText("Марина");
  await page.keyboard.type(" Олегу");
  const whole =
    "Марина — собрать список старых адресов до 12 января и отдать Олегу";
  await expect(line).toHaveText(whole);
  await expect.poll(() => texts(page)).toContain(whole);
});

test("race: a word being composed is not touched", async ({ page }) => {
  await meeting(page, { scene: "stopped" });
  await caretAtEnd(page, 0);
  const client = await page.context().newCDPSession(page);
  await client.send("Input.imeSetComposition", {
    text: "か",
    selectionStart: 1,
    selectionEnd: 1,
  });
  await page.evaluate(() =>
    window.mock.edit("main", ({ notes }) => {
      notes[1].text = "Запуск в феврале?";
    }),
  );
  await page.waitForTimeout(900);
  await expect(page.locator("#editor")).not.toContainText("феврале");
  await client.send("Input.insertText", { text: "会" });
  await expect(page.locator("#editor > div").nth(1)).toHaveText(
    "Запуск в феврале?",
  );
  await expect
    .poll(() => texts(page))
    .toEqual(["Спросить про тарифы会", "Запуск в феврале?"]);
});

test("race: a title from the model against the one being typed", async ({
  page,
}) => {
  await meeting(page, { scene: "stopped" });
  await page.locator("#title").click();
  await page.keyboard.type("Мой сайт ");
  await page.evaluate(() =>
    window.mock.edit("main", ({ item }) => (item.title = "Другое название")),
  );
  await page.waitForTimeout(300);
  await page.keyboard.type("и");
  await expect(page.locator("#title")).toHaveValue("Мой сайт и");
  await expect
    .poll(() => page.evaluate(() => window.mock.state.meetings[0].item.title))
    .toBe("Мой сайт и");
  // Nothing typed is waiting any more: the news of the backend is shown.
  await page.evaluate(() =>
    window.mock.edit("main", ({ item }) => (item.title = "Третье")),
  );
  await expect(page.locator("#title")).toHaveValue("Третье");
});

test("the last words are saved before anything that needs them", async ({
  page,
}) => {
  await meeting(page, { scene: "ready" });
  const order = () =>
    page.evaluate(() =>
      window.mock.log
        .map(([name]) => name)
        .filter((name) =>
          /save_meeting_notes|rename_meeting|ask_meeting|write_meeting/.test(
            name,
          ),
        ),
    );
  const type = async (text: string) => {
    await page.getByRole("tab", { name: "Заметки" }).click();
    await caretAtEnd(page, 0);
    await page.keyboard.type(text);
  };
  // Asking.
  await page
    .getByRole("textbox", { name: "Спросите о встрече" })
    .fill("Что дальше?");
  await type(" раз");
  await page.getByRole("textbox", { name: "Спросите о встрече" }).click();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Копировать" })).toBeVisible();
  expect(await order()).toEqual(["save_meeting_notes", "ask_meeting"]);
  await page.keyboard.press("Escape");
  // Naming a speaker: the old name was typed a moment ago.
  await page.evaluate(() => (window.mock.log.length = 0));
  await type(" для Спикер 1");
  await page.evaluate(() => {
    document.getElementById("tab-feed")!.click();
  });
  await page.getByRole("button", { name: "Спикер 1" }).first().click();
  await page.keyboard.type("Марина");
  await page.keyboard.press("Enter");
  await expect(page.getByText("теперь «Марина»")).toBeVisible();
  expect(await order()).toEqual([
    "save_meeting_notes",
    "rename_meeting_speaker",
  ]);
  expect((await texts(page))[0]).toBe("Спросить про тарифы раз для Марина");
  await expect(page.locator("#editor > div").first()).toHaveText(
    "Спросить про тарифы раз для Марина",
  );
  // Writing the notes anew.
  await page.evaluate(() => (window.mock.log.length = 0));
  await type(" три");
  await page.getByRole("button", { name: "Действия со встречей" }).click();
  await page.getByRole("button", { name: "Переписать заметки" }).click();
  await expect(page.getByText("Пишу заметки…")).toBeVisible();
  await expect(page.getByText("Пишу заметки…")).toBeHidden();
  expect(await order()).toEqual(["save_meeting_notes", "write_meeting_notes"]);
  expect((await texts(page))[0]).toBe("Спросить про тарифы раз для Марина три");
});

test("the last words are saved when the window closes or shows another", async ({
  page,
}) => {
  await meeting(page, { scene: "ready" });
  await caretAtEnd(page, 0);
  await page.keyboard.type(" раз");
  await page.evaluate(() => {
    Object.defineProperty(document, "hidden", {
      value: true,
      configurable: true,
    });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  expect(await texts(page)).toContain("Спросить про тарифы раз");
  await page.evaluate(() => {
    Object.defineProperty(document, "hidden", { value: false });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await page.keyboard.type(" два");
  await page.locator("#title").fill("Сайт");
  await page.evaluate(() =>
    window.mock.emit("meeting-window-show", { id: "plan" }),
  );
  await expect(page.locator("#title")).toHaveValue("Планёрка");
  await expect(page.locator("#editor")).toContainText("Коротко о встрече");
  expect(await texts(page)).toContain("Спросить про тарифы раз два");
  expect(
    await page.evaluate(() => window.mock.state.meetings[0].item.title),
  ).toBe("Сайт");
  expect(
    (await called(page, "save_meeting_notes")).map(({ id }) => id),
  ).toEqual(["main", "main"]);
});

test("notes written by themselves come into the open window", async ({
  page,
}) => {
  await meeting(page, { scene: "stopped" });
  await caretAtEnd(page, 1);
  await page.keyboard.type(" Или позже");
  await page.evaluate(() =>
    (window as any).__TAURI_INTERNALS__.invoke("write_meeting_notes", {
      // eslint-disable-line
      id: "main",
    }),
  );
  await expect(page.getByText("Пишу заметки…")).toBeVisible();
  await expect(page.getByText("Пишу заметки…")).toBeHidden();
  await expect(page.locator("#editor > div")).toHaveCount(21);
  await expect(page.locator("#editor > div").nth(1)).toHaveText(
    "Запуск точно в январе? Или позже",
  );
  expect((await texts(page))[1]).toBe("Запуск точно в январе? Или позже");
  await expect(page.locator("#editor")).toHaveAttribute(
    "contenteditable",
    "true",
  );
  await expect(page.getByRole("button", { name: /заметки$/ })).toHaveCount(0);
});

test("a meeting without a name", async ({ page }) => {
  await meeting(page, { scene: "stopped" });
  await expect(page.locator("#title")).toHaveValue("");
  await expect(page.locator("#title")).toHaveAttribute(
    "placeholder",
    "Новая встреча",
  );
  await expect(page).toHaveTitle("Встреча 29 декабря, 14:30");
  await page.waitForTimeout(200);
  await shot(page, "untitled");
  // A name that is deleted brings the default one back.
  await page.locator("#title").fill("Сайт");
  await expect(page).toHaveTitle("Сайт");
  await page.locator("#title").fill("");
  await expect(page).toHaveTitle("Встреча 29 декабря, 14:30");
});

test("list: a meeting without a name", async ({ page }) => {
  await list(page, { scene: "stopped" });
  await expect(page.locator(".meet .name").first()).toHaveText(
    "Встреча 29 декабря, 14:30",
  );
  await page
    .getByRole("button", { name: "Действия: Встреча 29 декабря, 14:30" })
    .click();
  await shot(page, "list-untitled");
});

/* ---------- The window under the tray icon ---------- */

const popup = async (page: Page, options: Record<string, unknown> = {}) => {
  await start(
    page,
    "/src/meeting-popup/index.html",
    {
      popup: {
        kind: "call_found",
        title: "Zoom",
        file: null,
        detail: null,
        duration_secs: 0,
        uploaded: false,
        audio_goes_to_cloud: false,
        targets: [],
        lost: null,
      },
      ...options,
    },
    { width: 370, height: 200 },
  );
  const dialog = page.getByRole("dialog", { name: "Похоже, началась встреча" });
  await expect(dialog).toBeVisible();
  await expect(dialog).toHaveAccessibleDescription("Zoom использует микрофон");
  return dialog;
};

for (const theme of ["light", "dark"])
  test(`popup: a call, record, ${theme}`, async ({ page }) => {
    const dialog = await popup(page, { theme });
    await page.waitForTimeout(200);
    await shot(page, `call_${theme}`);
    await page.getByRole("button", { name: "Записать", exact: true }).click();
    await expect(dialog).toHaveCount(0);
    expect(await called(page, "accept_meeting_call")).toHaveLength(1);
    expect(await called(page, "decline_meeting_call")).toHaveLength(0);
  });

test("popup: a call, do not record", async ({ page }) => {
  const dialog = await popup(page);
  await page.getByRole("button", { name: "Не записывать" }).click();
  await expect(dialog).toHaveCount(0);
  expect(await called(page, "decline_meeting_call")).toHaveLength(1);
});

test("popup: Escape is a no", async ({ page }) => {
  const dialog = await popup(page);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(await called(page, "decline_meeting_call")).toHaveLength(1);
  expect(await called(page, "accept_meeting_call")).toHaveLength(0);
});

test("text of the model is never HTML", async ({ page }) => {
  await meeting(page, {
    scene: "ready",
    answer: "- <img src=x onerror=alert(1)> **<i>жир</i>**",
  });
  await page.getByRole("textbox", { name: "Спросите о встрече" }).fill("?");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Копировать" })).toBeVisible();
  await expect(page.locator(".reply img, .reply i")).toHaveCount(0);
  await expect(page.locator(".reply b")).toHaveText("<i>жир</i>");
});

const chip = (page: Page) => page.getByRole("button", { name: /^Где хранить/ });
const dialog = (page: Page) => page.getByRole("dialog");
/** Retried: the page may be asked between two frames. */
const inside = (page: Page, selector: string) =>
  expect(async () => {
    const box = (await page.locator(selector).boundingBox())!;
    const { width, height } = page.viewportSize()!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.y).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(width);
    expect(box.y + box.height).toBeLessThanOrEqual(height);
  }).toPass({ timeout: 1000 });
const lastPlace = async (page: Page) =>
  (await called(page, "set_meeting_place")).at(-1);
const SITE = "00000001-0000-4000-8000-000000000000";
const HEALTH = "00000007-0000-4000-8000-000000000000";
const SIZES = [
  { width: 520, height: 760 },
  { width: 320, height: 480 },
];

for (const theme of ["light", "dark"])
  for (const size of SIZES) {
    const where = `${theme}, ${size.width} px`;
    const name = `${size.width}_${theme}`;

    test(`window: the picker of a place, ${where}`, async ({ page }) => {
      await meeting(page, { scene: "ready", theme, size });
      await expect(chip(page)).toHaveText("Личное");
      await chip(page).click();
      const find = page.getByPlaceholder("Найти категорию");
      await expect(find).toBeFocused();
      // Two of its own, one of them in a category.
      await expect(
        dialog(page).getByRole("button", { name: /^Личное/ }),
      ).toHaveAttribute("aria-pressed", "true");
      await expect(
        dialog(page).getByRole("button", { name: "Команда 6" }),
      ).toBeVisible();
      await expect(
        dialog(page).getByRole("button", { name: "Учёба 1" }),
      ).toHaveCount(1);
      await expect(dialog(page).getByText("Все встречи")).toHaveCount(0);
      const colors = await dialog(page)
        .locator(".sub .pi")
        .evaluateAll((all) => all.map((each) => getComputedStyle(each).color));
      expect(new Set(colors).size).toBe(8);
      expect(colors[2]).toBe("rgb(217, 72, 139)"); // Marketing, #d9488b
      await inside(page, ".menu");
      await shot(page, `places_${name}`);

      // Searching.
      await find.fill("сай");
      await expect(dialog(page).locator(".sub")).toHaveText([/Сайт/]);
      await find.fill("абракадабра");
      await expect(page.getByText("Такой категории нет.")).toBeVisible();
      await find.fill("");

      // A category, a section, and back.
      await dialog(page).getByRole("button", { name: "Сайт 0" }).click();
      await expect(chip(page)).toHaveText("Сайт");
      await expect(chip(page)).toHaveAccessibleName(
        "Где хранить: Команда › Сайт",
      );
      await expect(chip(page)).toBeFocused();
      expect(await lastPlace(page)).toEqual({
        id: "main",
        categoryId: SITE,
        team: true,
      });
      await expect(
        page.getByText("Встреча теперь здесь: Команда › Сайт"),
      ).toBeVisible();
      await shot(page, `moved_${name}`);
      await page.getByRole("button", { name: "Вернуть", exact: true }).click();
      await expect(chip(page)).toHaveText("Личное");
      expect(await lastPlace(page)).toEqual({
        id: "main",
        categoryId: null,
        team: false,
      });
      await chip(page).click();
      await dialog(page)
        .getByRole("button", { name: /^Команда/ })
        .click();
      await expect(chip(page)).toHaveText("Команда");
      expect(await lastPlace(page)).toEqual({
        id: "main",
        categoryId: null,
        team: true,
      });

      // The bin asks. No, Escape, then yes and a way back.
      await chip(page).click();
      const row = dialog(page).locator(".catrow", { hasText: "Здоровье" });
      const bin = row.getByRole("button", {
        name: "Удалить категорию «Здоровье»",
      });
      const no = row.getByRole("button", { name: "Не удалять" });
      const yes = row.getByRole("button", { name: "Да, удалить «Здоровье»" });
      await row.hover();
      await bin.click();
      await expect(no).toBeFocused();
      await page.waitForTimeout(100);
      await shot(page, `asking_${name}`);
      expect((await no.boundingBox())!.x).toBeLessThan(
        (await yes.boundingBox())!.x,
      );
      await no.click();
      await expect(bin).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(no).toBeFocused();
      await page.keyboard.press("Escape");
      await expect(bin).toBeFocused();
      await expect(dialog(page)).toBeVisible();
      expect(await called(page, "delete_meeting_category")).toHaveLength(0);
      await bin.click();
      await yes.click();
      expect(await called(page, "delete_meeting_category")).toEqual([
        { id: HEALTH },
      ]);
      await expect(
        page.getByText(
          "Категория «Здоровье» удалена. Её встречи — в разделе «Личное»",
        ),
      ).toBeVisible();
      await inside(page, ".toast");
      await shot(page, `dropped_${name}`);
      await page.getByRole("button", { name: "Вернуть", exact: true }).click();
      await chip(page).click();
      await expect(row).toHaveCount(1);

      // A new category starts in the section of the meeting.
      await find.fill("Дизайн");
      await page.getByRole("button", { name: "Новая категория" }).click();
      const field = page.getByLabel("Название категории");
      await expect(field).toBeFocused();
      await expect(field).toHaveValue("Дизайн");
      await expect(page.getByText("Для встреч команды.")).toBeVisible();
      await page
        .getByRole("group", { name: "Где создать" })
        .getByRole("button", { name: "Личное" })
        .click();
      await expect(page.getByText("Видите только вы.")).toBeVisible();
      await inside(page, ".menu");
      await page.mouse.move(1, 1);
      await shot(page, `newcategory_${name}`);
      await page.getByRole("button", { name: "Создать", exact: true }).click();
      await expect(chip(page)).toHaveText("Дизайн");
      expect(await called(page, "add_meeting_category")).toEqual([
        { name: "Дизайн", team: false },
      ]);
      await expect(chip(page)).toHaveAccessibleName(
        "Где хранить: Личное › Дизайн",
      );
      // The same name again is the same category; Enter is enough.
      await chip(page).click();
      await find.fill("сайт");
      await page.getByRole("button", { name: "Новая категория" }).click();
      await page.keyboard.press("Enter");
      await expect(chip(page)).toHaveText("Сайт");
      expect(await called(page, "add_meeting_category")).toHaveLength(1);
      expect(
        await page.evaluate(() => document.documentElement.scrollWidth),
      ).toBe(size.width);
    });

    test(`window: links to what was uploaded, ${where}`, async ({ page }) => {
      await meeting(page, { scene: "ready", theme, size });
      await expect(page.locator(".pill")).toHaveCount(0);
      await page.getByRole("button", { name: "Загрузить в облако" }).click();
      await expect(page.getByText("Загружаем…")).toBeVisible();
      await expect(page.locator(".pill")).toHaveCount(2);
      const green = page.getByRole("img", { name: "Загружено" });
      if (size.width === 520) {
        await expect(green).toBeVisible();
        const icon = green.locator(".i");
        expect((await icon.boundingBox())!.width).toBe(18);
        await expect(icon).toHaveAttribute("fill", "none");
        await expect(icon).toHaveCSS("stroke-width", "2px");
      } else await expect(green).toBeHidden();
      // Both names are whole when nothing else is there.
      for (const label of await page.locator(".pill > .one").all())
        expect(await label.evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(
          0,
        );
      await shot(page, `uploaded_${name}`);

      const pages: [string, string, string][] = [
        [
          "Кабинет",
          "https://cabinet.example/main",
          "Откроется после входа в кабинет",
        ],
        [
          "Google Docs",
          "https://docs.google.com/document/d/main/edit",
          "Пока откроется только у вас",
        ],
      ];
      for (const [i, [label, url, note]] of pages.entries()) {
        await page.getByRole("button", { name: label, exact: true }).click();
        await expect
          .poll(async () =>
            (await called(page, "plugin:opener|open_url")).at(-1),
          )
          .toMatchObject({ url });
        const chain = page.getByRole("button", {
          name: `Скопировать ссылку: ${label}`,
        });
        const drawn = () => chain.locator("path").getAttribute("d");
        const link = await drawn();
        await page.clock.pauseAt(new Date(`2026-12-29T15:0${i}:00+03:00`));
        await chain.click();
        await expect(page.locator(".tip")).toHaveText(
          `Ссылка скопирована${note}`,
        );
        expect(await drawn()).not.toBe(link);
        await inside(page, ".tip");
        await page.waitForTimeout(250);
        await shot(page, `tip${i}_${name}`);
        await page.clock.runFor(1300);
        await expect(page.locator(".tip")).toBeVisible();
        await page.clock.runFor(400);
        await expect(page.locator(".tip")).toHaveCount(0);
        expect(await drawn()).toBe(link);
        await page.clock.resume();
        expect(await page.evaluate(() => window.mock.state.copied.at(-1))).toBe(
          url,
        );
      }

      // An edit makes the copy old; the links stay.
      await page.locator("#title").fill("Сайт");
      const update = page.getByRole("button", { name: "Обновить в облаке" });
      await expect(update).toBeVisible();
      await expect(green).toHaveCount(0);
      await expect(page.locator(".pill")).toHaveCount(2);
      for (const button of await page.locator(".titlebar button").all()) {
        const box = (await button.boundingBox())!;
        // The system's three buttons are on the left.
        expect(box.x).toBeGreaterThanOrEqual(76);
        expect(box.x + box.width).toBeLessThanOrEqual(size.width);
      }
      await page.waitForTimeout(1500);
      await shot(page, `old_${name}`);
      await update.click();
      await expect(update).toHaveCount(0);
      await expect(page.locator(".pill")).toHaveCount(2);

      const more = page.getByRole("button", { name: "Действия со встречей" });
      await more.click();
      await shot(page, `more_${name}`);
      await page.getByRole("button", { name: "Переписать заметки" }).click();
      await expect(page.getByText("Пишу заметки…")).toBeVisible();
    });
  }

test("window: the note says who can open the Google document", async ({
  page,
}) => {
  await meeting(page, { scene: "ready", cloud: "done", googleOnly: true });
  const chain = page.getByRole("button", {
    name: "Скопировать ссылку: Google Docs",
  });
  await chain.click();
  const tip = page.locator(".tip");
  await expect(tip).toContainText("Пока откроется только у вас");
  await page.evaluate(() =>
    window.mock.edit("main", ({ item }) => (item.google_open = true)),
  );
  await expect(tip).toHaveCount(0);
  await chain.click();
  await expect(tip).toContainText("Откроется у всех, у кого есть ссылка");
  await inside(page, ".tip");
});

test("window: only the pills of places that have the meeting", async ({
  page,
}) => {
  await meeting(page, { scene: "ready", cloud: "done", cabinetOnly: true });
  await expect(page.locator(".pill > .one")).toHaveText(["Кабинет"]);
  await page.evaluate(() =>
    window.mock.edit("main", ({ item }) => {
      item.google_url = "https://docs.google.com/document/d/x/edit";
      item.cabinet_url = null;
    }),
  );
  await expect(page.locator(".pill > .one")).toHaveText(["Google Docs"]);
  // The last upload failed: the earlier copy is still there.
  await page.evaluate(() =>
    window.mock.edit("main", ({ item }) => (item.cloud = "failed")),
  );
  await expect(
    page.getByRole("button", { name: "Не удалось загрузить. Повторить" }),
  ).toHaveText("Повторить");
  await expect(page.locator(".pill")).toHaveCount(1);
});

test("window: a link that could not be copied is said", async ({ page }) => {
  await meeting(page, {
    scene: "ready",
    cloud: "done",
    fail: { clipboard: true },
  });
  await page
    .getByRole("button", { name: "Скопировать ссылку: Кабинет" })
    .click();
  await expect(page.getByText("Не удалось скопировать ссылку")).toBeVisible();
  await expect(page.locator(".tip")).toHaveCount(0);
  expect(errors.splice(0)).toHaveLength(1);
});

test("window: notes are rewritten only when the model wrote some", async ({
  page,
}) => {
  await meeting(page, { scene: "stopped" });
  await page.getByRole("button", { name: "Действия со встречей" }).click();
  await expect(
    page.getByRole("button", { name: "Скопировать как Markdown" }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Переписать заметки" }),
  ).toHaveCount(0);
});

test("window: a place that could not be set goes back", async ({ page }) => {
  await meeting(page, {
    scene: "ready",
    fail: { set_meeting_place: "disk is full" },
  });
  await chip(page).click();
  await dialog(page)
    .getByRole("button", { name: /^Команда/ })
    .click();
  await expect(page.getByText("disk is full")).toBeVisible();
  await expect(chip(page)).toHaveText("Личное");
});

test("window: deleting the meeting and bringing it back", async ({ page }) => {
  await meeting(page, { scene: "ready" });
  await page.locator("#title").fill("Сайт");
  await page.getByRole("button", { name: "Действия со встречей" }).click();
  await page.getByRole("button", { name: "Удалить встречу" }).click();
  await expect(page.getByText("Встреча удалена.")).toBeVisible();
  await shot(page, "deleted");
  await page.getByRole("button", { name: "Вернуть", exact: true }).click();
  await expect(page.locator("#title")).toHaveValue("Сайт");
  await expect(page.locator(".body")).toBeVisible();
  expect(await called(page, "delete_meeting")).toHaveLength(0);
  await page.getByRole("button", { name: "Действия со встречей" }).click();
  await page.getByRole("button", { name: "Удалить встречу" }).click();
  await expect
    .poll(() => called(page, "delete_meeting"), { timeout: 8000 })
    .toEqual([{ id: "main" }]);
  await expect(page.getByText("Встреча удалена.")).toBeVisible();
});

test("no cloud: no cloud controls, categories stay", async ({ page }) => {
  await meeting(page, { scene: "ready", cloud: "off" });
  await expect(chip(page)).toBeVisible();
  await expect(page.locator(".cloud button")).toHaveCount(0);
  await expect(page.locator("#editor > div")).toHaveCount(21);
});

test("other states of the feed", async ({ page }) => {
  await meeting(page, { scene: "broken" });
  await page.getByRole("tab", { name: "Транскрипция" }).click();
  await expect(
    page.getByText("Не удалось обработать запись. decoder: no such file"),
  ).toBeAttached();
  // Another meeting being recorded blocks the button.
  await page.evaluate(() =>
    window.mock.emit("meeting-status", {
      phase: "recording",
      elapsed_secs: 3,
      popup: null,
    }),
  );
  await expect(
    page.getByRole("button", { name: "Сначала остановите текущую запись" }),
  ).toBeDisabled();
});

for (const theme of ["light", "dark"])
  test(`narrow window, ${theme}`, async ({ page }) => {
    await meeting(page, {
      scene: "ready",
      theme,
      size: { width: 320, height: 480 },
    });
    await page.getByRole("textbox", { name: "Спросите о встрече" }).click();
    await page.waitForTimeout(300);
    await shot(page, `narrow_${theme}`);
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth),
    ).toBe(320);
  });

test("dark window", async ({ page }) => {
  await meeting(page, { scene: "ready", theme: "dark" });
  await page.waitForTimeout(300);
  await shot(page, "ready_dark");
  await page.getByRole("tab", { name: "Транскрипция" }).click();
  await shot(page, "feed_dark");
});

test("keyboard: tabs, menu, Escape", async ({ page }) => {
  await meeting(page, { scene: "ready" });
  await page.getByRole("tab", { name: "Заметки" }).focus();
  await page.keyboard.press("ArrowRight");
  await expect(page.getByRole("tab", { name: "Транскрипция" })).toBeFocused();
  const more = page.getByRole("button", { name: "Действия со встречей" });
  await more.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByRole("button", { name: "Переписать заметки" }),
  ).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(
    page.getByRole("button", { name: "Скопировать как Markdown" }),
  ).toBeFocused();
  // Tab stays inside, like the arrows.
  await page.keyboard.press("Shift+Tab");
  await expect(
    page.getByRole("button", { name: "Переписать заметки" }),
  ).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(more).toBeFocused();
});

test("list: search, upload, delete", async ({ page }) => {
  await list(page);
  await expect(page.locator(".meet")).toHaveCount(8);
  await page.waitForTimeout(300);
  await shot(page, "list");
  expect(
    await page
      .locator(".cloudbtn .i")
      .first()
      .evaluate((i) => i.getBoundingClientRect().width),
  ).toBe(20);
  await expect(page.locator(".cloudbtn .i").first()).toHaveCSS(
    "stroke-width",
    "2px",
  );
  const search = page.getByRole("searchbox");
  await search.fill("тариф");
  await expect(page.locator("mark")).toHaveText("тариф");
  await expect(page.locator(".meet")).toHaveCount(1);
  await shot(page, "search");
  await search.fill("абракадабра");
  await expect(
    page.getByText("По запросу «абракадабра» ничего нет."),
  ).toBeVisible();
  await shot(page, "notfound");
  await page.getByRole("button", { name: "Показать все встречи" }).click();
  await expect(page.locator(".meet")).toHaveCount(8);
  await page
    .locator(".meet")
    .nth(1)
    .getByRole("button", { name: "Не загружено" })
    .click();
  await expect(page.locator(".cloudbtn .spin")).toBeVisible();
  await shot(page, "uploading");
  await expect(page.locator(".cloudbtn.up")).toHaveCount(4);
  await page.locator(".cloudbtn.up").first().click();
  await expect
    .poll(() => called(page, "plugin:opener|open_url"))
    .toHaveLength(1);
  await page.locator(".meet").nth(0).locator(".open").click();
  await expect(page.locator(".meet.now")).toHaveCount(1);
  await page
    .getByRole("button", { name: "Действия: Реклама на январь" })
    .click();
  await shot(page, "rowmenu");
  await page.getByRole("button", { name: "Удалить встречу" }).click();
  await expect(page.locator(".meet")).toHaveCount(7);
  await expect(
    page.getByText("Папка встречи в Корзине. Копия в кабинете осталась"),
  ).toBeVisible();
  await shot(page, "undelete");
  await page.getByRole("button", { name: "Вернуть", exact: true }).click();
  await expect(page.locator(".meet")).toHaveCount(8);
});

for (const theme of ["light", "dark"])
  for (const size of [
    { width: 790, height: 592 },
    { width: 520, height: 592 },
    { width: 320, height: 592 },
  ]) {
    const name = `${size.width}_${theme}`;
    test(`list: places, ${theme}, ${size.width} px`, async ({ page }) => {
      await list(page, { theme });
      await page.setViewportSize(size);
      await expect(page.locator(".meet .cat")).toHaveText([
        "Маркетинг",
        "Планирование",
        "Найм",
        "Поддержка",
        "Учёба",
        "Личное",
        "Команда",
        "Продажи",
      ]);
      await expect(page.locator(".meet .cat .i")).toHaveCount(8);
      const filter = page.getByRole("button", { name: /^Показать: / });
      const choose = async (choice: RegExp | string) => {
        await filter.click();
        await dialog(page).getByRole("button", { name: choice }).click();
        await expect(filter).toBeFocused();
      };
      await expect(filter).toHaveText("Все встречи");
      await filter.click();
      await expect(
        dialog(page).getByRole("button", { name: "Все встречи" }),
      ).toHaveAttribute("aria-pressed", "true");
      await expect(
        dialog(page).getByRole("button", { name: "Личное 2" }),
      ).toBeVisible();
      await inside(page, ".menu");
      await shot(page, `filter_${name}`);
      await page.keyboard.press("Escape");
      // A section has the meetings of its categories too.
      await choose("Личное 2");
      await expect(page.locator(".meet .cat")).toHaveText(["Учёба", "Личное"]);
      await choose("Команда 6");
      await expect(page.locator(".meet")).toHaveCount(6);
      await expect(filter).toHaveClass(/set/);
      await choose("Найм 1");
      await expect(page.locator(".meet")).toHaveCount(1);
      await expect(filter).toHaveAccessibleName("Показать: Команда › Найм");
      // The numbers are of all meetings, also while searching.
      await page.getByRole("searchbox").fill("дизайнер");
      await expect(page.locator("mark, .meet")).toHaveCount(1);
      await choose("Сайт 0");
      await expect(page.getByText("По запросу «дизайнер»")).toBeVisible();
      await page.getByRole("searchbox").fill("");
      await expect(page.getByText("Здесь встреч нет.")).toBeVisible();
      await page.getByRole("button", { name: "Показать все встречи" }).click();
      await expect(page.locator(".meet")).toHaveCount(8);

      // Moving from the menu of a row.
      const plan = page.locator(".meet", { hasText: "Планёрка" });
      const actions = plan.getByRole("button", { name: /^Действия/ });
      await actions.click();
      await expect(page.getByText("Google Docs")).toHaveCount(0);
      await page.getByRole("button", { name: "Переместить…" }).click();
      await expect(page.getByPlaceholder("Найти категорию")).toBeFocused();
      await expect(dialog(page).getByText("Все встречи")).toHaveCount(0);
      await expect(
        dialog(page).getByRole("button", { name: "Планирование", exact: true }),
      ).toHaveAttribute("aria-pressed", "true");
      await inside(page, ".menu");
      await page.waitForTimeout(100);
      await shot(page, `move_${name}`);
      await dialog(page).getByRole("button", { name: "Личное 2" }).click();
      await expect(plan.locator(".cat")).toHaveText("Личное");
      await expect(actions).toBeFocused();
      expect(await lastPlace(page)).toEqual({
        id: "plan",
        categoryId: null,
        team: false,
      });
      await expect(
        page.getByText("Встреча теперь здесь: Личное"),
      ).toBeVisible();
      await page.getByRole("button", { name: "Вернуть", exact: true }).click();
      await expect(plan.locator(".cat")).toHaveText("Планирование");

      // Deleting the category that filters, and bringing it back.
      await choose("Планирование 1");
      await expect(page.locator(".meet")).toHaveCount(1);
      await filter.click();
      const row = dialog(page).locator(".catrow", { hasText: "Планирование" });
      await row.hover();
      await row.getByRole("button", { name: /^Удалить/ }).click();
      await page.waitForTimeout(100);
      await shot(page, `list-asking_${name}`);
      await row.getByRole("button", { name: "Не удалять" }).click();
      await row.getByRole("button", { name: /^Удалить/ }).click();
      await row.getByRole("button", { name: /^Да, удалить/ }).click();
      await expect(page.locator(".meet")).toHaveCount(8);
      await expect(filter).toHaveText("Все встречи");
      await expect(plan.locator(".cat")).toHaveText("Команда");
      await expect(
        page.getByText("Её встречи — в разделе «Команда»"),
      ).toBeVisible();
      await page.getByRole("button", { name: "Вернуть", exact: true }).click();
      await expect(plan.locator(".cat")).toHaveText("Планирование");

      // A new category of the team becomes the filter.
      await page.getByRole("button", { name: "Показать: " }).click();
      await page.getByRole("button", { name: "Новая категория" }).click();
      await page.getByRole("button", { name: "Создать", exact: true }).click();
      await expect(page.getByLabel("Название категории")).toBeFocused();
      await page.keyboard.type("Финансы");
      await dialog(page).getByRole("button", { name: "Команда" }).click();
      await inside(page, ".menu");
      await shot(page, `list-new_${name}`);
      await page.getByRole("button", { name: "Создать", exact: true }).click();
      await expect(filter).toHaveText("Финансы");
      expect(await called(page, "add_meeting_category")).toEqual([
        { name: "Финансы", team: true },
      ]);
      await page.getByRole("button", { name: "Показать все встречи" }).click();

      // The link of the document.
      await page
        .getByRole("button", { name: "Действия: Реклама на январь" })
        .click();
      await inside(page, ".menu");
      await shot(page, `rowmenu_${name}`);
      await page
        .getByRole("button", { name: "Скопировать ссылку на Google Docs" })
        .click();
      await expect(page.getByText("Ссылка скопирована")).toBeVisible();
      expect(await page.evaluate(() => window.mock.state.copied)).toEqual([
        "https://docs.google.com/document/d/ads/edit",
      ]);
      await shot(page, `places-list_${name}`);
    });
  }

test("list: live row, no start button", async ({ page }) => {
  await list(page, { scene: "rec" });
  const row = page.locator(".meet").first();
  await expect(row).toContainText("Встреча 29 декабря, 14:30");
  await expect(row).toContainText(/Идёт запись2:1/);
  await expect(row.locator(".cloudbtn")).toBeDisabled();
  await expect(page.getByRole("button", { name: /Начать/ })).toHaveCount(0);
  await shot(page, "list-live");
});

test("list: empty, and switched off", async ({ page }) => {
  await list(page, { empty: true });
  await expect(page.getByText("Встреч пока нет")).toBeVisible();
  await shot(page, "empty");
  await page.evaluate(
    () => (window.mock.state.settings.meeting_enabled = false),
  );
});

test("settings: calls and the folder", async ({ page }) => {
  await list(page, {});
  await page.getByRole("tab", { name: "Настройки" }).click();
  await expect(page.getByTitle(/\/Встречи$/)).toBeVisible();
  await page.waitForTimeout(200);
  await shot(page, "settings");
  await page.getByText("Папка для встреч").scrollIntoViewIfNeeded();
  await page.getByText("Хранить аудио").scrollIntoViewIfNeeded();
  await shot(page, "settings2");
  const auto = page.getByRole("checkbox", { name: "Начинать без вопроса" });
  await expect(auto).toBeEnabled();
  await page
    .getByRole("checkbox", { name: "Предлагать запись" })
    .evaluate((e: HTMLInputElement) => e.click());
  await expect(auto).toBeDisabled();
  expect(await called(page, "update_meeting_settings")).toEqual([
    { patch: { meeting_offer_calls: false } },
  ]);
});

test("settings: the owner's name is there for the cabinet or Google", async ({
  page,
}) => {
  await list(page, {});
  await page.evaluate(() => (window.mock.state.googleEmail = "a@b.c"));
  const field = page.getByLabel("Ваше имя");
  const usable = () =>
    field.evaluate((e) => !e.closest("[inert]") && e.isConnected);
  const cabinet = page.getByRole("checkbox", { name: "Отправлять в кабинет" });
  await page.getByRole("tab", { name: "Настройки" }).click();
  await expect(page.getByText("Подключён a@b.c")).toBeVisible();
  for (const on of [false, true]) {
    if ((await cabinet.isChecked()) !== on)
      await cabinet.evaluate((e: HTMLInputElement) => e.click());
    await expect(cabinet).toBeChecked({ checked: on });
    await expect(field).toHaveCount(1);
    expect(await usable()).toBe(true);
  }
  await cabinet.evaluate((e: HTMLInputElement) => e.click());
  await expect(cabinet).toBeChecked({ checked: false });
  await field.fill("Илья");
  await field.press("Enter");
  await expect
    .poll(() => called(page, "update_meeting_settings"))
    .toContainEqual({ patch: { meeting_author: "Илья" } });
  await field.scrollIntoViewIfNeeded();
  await shot(page, "settings-author");
});

test("settings: documents are opened by link only with an account", async ({
  page,
}) => {
  await list(page, {});
  const settings = page.getByRole("tab", { name: "Настройки" });
  const byLink = page.getByRole("checkbox", {
    name: "Открывать документы по ссылке",
  });
  await settings.click();
  await expect(page.getByText("Аккаунт Google")).toBeVisible();
  await expect(byLink).toHaveCount(0);

  await page.getByRole("tab", { name: "Встречи" }).click();
  await page.evaluate(() => (window.mock.state.googleEmail = "a@b.c"));
  await settings.click();
  await expect(byLink).not.toBeChecked();
  await byLink.evaluate((e: HTMLInputElement) => e.click());
  await expect(byLink).toBeChecked();
  await expect
    .poll(() => called(page, "update_meeting_settings"))
    .toEqual([{ patch: { meeting_google_link: true } }]);
  await byLink.scrollIntoViewIfNeeded();
  await shot(page, "settings-by-link");
});

test("choosing a speaker model downloads it", async ({ page }) => {
  await list(page, { speakerModel: "missing" });
  await page.getByRole("tab", { name: "Настройки" }).click();
  const model = page.getByRole("button", { name: /^Модель: / });
  await expect(model).toHaveText("Выберите модель");
  await model.scrollIntoViewIfNeeded();
  await shot(page, "speaker-missing");
  const choose = async () => {
    await model.click();
    await page.getByRole("button", { name: /^Nemotron 3/ }).click();
  };
  await choose();
  await expect(page.getByText(/^Скачиваем: /)).toBeVisible();
  await page.getByRole("button", { name: "Отменить" }).click();
  await expect(model).toHaveText("Выберите модель");
  await page.waitForTimeout(600);
  await choose();
  await expect(
    model.getByRole("img", { name: /готова к работе/ }),
  ).toBeVisible();
  await expect(model).toContainText("Nemotron 3");
  await model.click();
  await shot(page, "speaker-ready");
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Удалить", exact: true }).click();
  await expect(model).toHaveText("Выберите модель");
});

test("the meeting window opens the settings of the section", async ({
  page,
}) => {
  await list(page, {});
  await page.getByText("История", { exact: true }).click();
  await page.evaluate(() =>
    window.mock.emit("show-section", { section: "meetings/settings" }),
  );
  await expect(page.getByRole("tab", { name: "Настройки" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await page.evaluate(() =>
    window.mock.emit("show-section", { section: "meetings" }),
  );
  await expect(page.getByRole("tab", { name: "Встречи" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
});

for (const theme of ["light", "dark"])
  test(`list at 390 px, ${theme}`, async ({ page }) => {
    await list(page, { theme, size: { width: 640, height: 640 } });
    await page.waitForTimeout(300);
    await shot(page, `list_${theme}`);
    await page.setViewportSize({ width: 390, height: 700 });
    await page.waitForTimeout(200);
    await shot(page, `list390_${theme}`);
  });
