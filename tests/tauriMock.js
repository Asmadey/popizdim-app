// A stand-in for the Tauri side of the meetings, injected by Playwright before
// the page loads. It is not imported by the app and never gets into a build.
// `window.mock` gives the test the state, the log of commands and `emit`.
(() => {
  const options = window.__MOCK_OPTIONS__ ?? {};
  const callbacks = new Map();
  const listeners = new Map();
  let nextId = 1;
  const wait = (ms) => new Promise((done) => setTimeout(done, ms));

  const say = (list, step) =>
    list.map(([speaker, text], i) => ({
      speaker,
      start_ms: 3000 + Math.round(i * step),
      end_ms: 3000 + Math.round((i + 0.8) * step),
      text,
    }));
  const LINES = [
    ["me", "Всем привет. Сегодня решаем, когда запускаем новый сайт."],
    ["1", "Привет. По разработке успеваем к пятнадцатому января."],
    ["1", "Главная и каталог готовы, форма заявки будет в пятницу."],
    ["2", "У меня не хватает текстов для страницы тарифов."],
    ["me", "А что с ними? Кто согласует цены?"],
    ["2", "Я согласую. Цены ещё обсуждаем, к девятому января закончу."],
    [
      "1",
      "Если тексты придут девятого, у нас останется четыре дня на проверку.",
    ],
    ["me", "Этого хватит?"],
    [
      "1",
      "Хватит, если уберём анимацию с главной. Она тормозит на старых телефонах.",
    ],
    ["2", "Я за. Анимацию можно вернуть в феврале."],
    ["me", "Хорошо, запускаемся без анимации."],
    [
      "1",
      "Ещё важно не потерять старые ссылки. На них приходит половина посетителей из поиска.",
    ],
    ["me", "Сделаешь перенаправления?"],
    ["1", "Да, список старых адресов соберу до двенадцатого."],
    ["2", "А кто проверит формы на телефоне?"],
    ["me", "Я проверю двенадцатого вечером."],
    ["2", "Тогда письмо клиентам отправлю в день запуска, утром."],
    [
      "me",
      "Давайте тринадцатого созвонимся на пятнадцать минут и решим, готовы ли мы.",
    ],
    [
      "1",
      "Договорились. Если что-то сломается, вернём старый сайт за десять минут.",
    ],
    ["me", "Отлично. Тогда всё, спасибо."],
  ];
  const NOTES = `## Главное
- Новый сайт запускаем 15 января
  - Главная и каталог готовы, форма заявки будет в пятницу
- Главный риск — тексты для страницы тарифов
  - Цены ещё обсуждают, поэтому текстов пока нет
## Решения
- Запускаемся без анимации на главной
  - Она тормозит на старых телефонах
  - Вернуться к ней можно в феврале
- Старые ссылки сохраняем и перенаправляем
  - По ним приходит половина посетителей из поиска
- Если что-то сломается, возвращаем старый сайт за 10 минут
## Задачи
- Спикер 2 — согласовать цены и тексты тарифов до 9 января
- Спикер 1 — собрать список старых адресов до 12 января
- Я — проверить формы на телефоне 12 января
- Спикер 2 — отправить письмо клиентам в день запуска
## Дальше
- 13 января созвон на 15 минут: решаем, готовы ли к запуску`;
  const ANSWER = `У вас две задачи:

- Проверить формы на телефоне 12 января вечером
- Собрать всех на созвон 13 января и решить, готовы ли к запуску`;
  const note = (kind, text, ai = false, level = 0) => ({
    kind,
    level,
    text,
    ai,
  });
  const DRAFT = [
    note("li", "Спросить про тарифы"),
    note("li", "Запуск точно в январе?"),
  ];
  const parsed = (text) =>
    text
      .split("\n")
      .filter((line) => line.trim())
      .map((line) => {
        const item = /^(\s*)- (.*)/.exec(line);
        return item
          ? note("li", item[2], true, item[1].length / 2)
          : note("h2", line.replace("## ", ""), true);
      });

  const cloud = options.cloud ?? "none";
  // The last digit is the number of the color.
  const categoryId = (i) => `0000000${i}-0000-4000-8000-000000000000`;
  const CATEGORIES = [
    ["Маркетинг", true],
    ["Сайт", true],
    ["Планирование", true],
    ["Продажи", true],
    ["Найм", true],
    ["Поддержка", true],
    ["Учёба", false],
    ["Здоровье", false],
  ].map(([name, team], i) => ({ id: categoryId(i), name, team }));
  const pages = (id) => ({
    cabinet_url: options.googleOnly ? null : `https://cabinet.example/${id}`,
    google_url: options.cabinetOnly
      ? null
      : `https://docs.google.com/document/d/${id}/edit`,
    google_open: false,
  });
  /** `place`: a category, or "team" / "personal" without one. */
  const past = (id, at, mins, title, place, state, lines) => ({
    item: {
      id,
      title,
      started_at: at,
      duration_secs: mins * 60,
      category_id: CATEGORIES.some((c) => c.id === place) ? place : null,
      team: place === "team" || !!CATEGORIES.find((c) => c.id === place)?.team,
      state: "ready",
      error: null,
      cloud: cloud === "off" ? "off" : state,
      ...(state === "none"
        ? { cabinet_url: null, google_url: null, google_open: false }
        : pages(id)),
      has_audio: true,
    },
    lines: say(lines, 20000),
    resumed: [],
    speakers: {},
    chat: [],
    notes: [note("h2", "Главное", true), note("li", "Коротко о встрече", true)],
    notes_until_ms: mins * 60000,
  });
  const meetings = options.empty
    ? []
    : [
        past(
          "ads",
          "2026-12-29T11:00:00+03:00",
          38,
          "Реклама на январь",
          categoryId(0),
          "done",
          [
            ["1", "Давайте решим, сколько тратим на рекламу в январе."],
            ["2", "Предлагаю двести тысяч, половину на поиск."],
            ["me", "Согласен. Что с баннерами?"],
          ],
        ),
        past(
          "plan",
          "2026-12-29T09:30:00+03:00",
          14,
          "Планёрка",
          categoryId(2),
          "none",
          [
            ["me", "Коротко: кто чем занят сегодня?"],
            ["1", "Доделываю каталог, вечером покажу."],
            ["me", "Хорошо, я отвечу клиентам и посмотрю тарифы."],
          ],
        ),
        past(
          "design",
          "2026-12-28T16:00:00+03:00",
          52,
          "Собеседование с дизайнером",
          categoryId(4),
          "none",
          [["me", "Расскажите о последнем проекте."]],
        ),
        past(
          "returns",
          "2026-12-28T12:15:00+03:00",
          27,
          "Возвраты за декабрь",
          categoryId(5),
          "old",
          [["1", "В декабре вернули одиннадцать заказов."]],
        ),
        past(
          "lesson",
          "2026-12-27T18:00:00+03:00",
          50,
          "Урок английского",
          categoryId(6),
          "none",
          [["1", "Сегодня повторим прошедшее время."]],
        ),
        past(
          "bank",
          "2026-12-27T12:00:00+03:00",
          9,
          "Звонок в банк",
          "personal",
          "none",
          [["me", "Хочу узнать условия по вкладу."]],
        ),
        past(
          "print",
          "2026-12-26T15:00:00+03:00",
          64,
          "Договор с типографией",
          "team",
          "done",
          [["1", "Тираж пять тысяч, срок десять рабочих дней."]],
        ),
        past(
          "sales",
          "2026-12-24T10:00:00+03:00",
          45,
          "Итоги года по продажам",
          categoryId(3),
          "done",
          [["1", "За год продажи выросли на треть."]],
        ),
      ];

  const scene = options.scene;
  if (scene) {
    const recording = scene === "rec";
    const written = scene === "ready";
    meetings.unshift({
      item: {
        id: "main",
        title: written ? "Запуск нового сайта" : "",
        started_at: "2026-12-29T14:30:00+03:00",
        duration_secs: recording ? 0 : 507,
        category_id: null,
        team: false,
        error: null,
        cloud,
        ...(cloud === "done" || cloud === "old" || cloud === "failed"
          ? pages("main")
          : { cabinet_url: null, google_url: null, google_open: false }),
        has_audio: true,
        state: recording
          ? "recording"
          : scene === "processing"
            ? "processing"
            : scene === "broken"
              ? "failed"
              : "ready",
      },
      lines:
        scene === "silent"
          ? []
          : say(recording ? LINES.slice(0, 5) : LINES, 25500),
      resumed: [],
      speakers: {},
      chat: [],
      notes: written ? [...DRAFT, ...parsed(NOTES)] : DRAFT,
      notes_until_ms: written ? 507000 : null,
    });
    if (scene === "broken") meetings[0].item.error = "decoder: no such file";
  }

  const state = {
    meetings,
    deleted: new Map(),
    current: scene ? "main" : null,
    categories: CATEGORIES,
    /** What was copied to the clipboard. */
    copied: [],
    elapsed: scene === "rec" ? 135 : 0,
    fail: { ...options.fail },
    /** Milliseconds by command: how late its answer comes. */
    slow: {},
    popup: options.popup ?? null,
    heard: options.heard ?? "Что решили про тарифы?",
    settings: {
      app_language: options.language ?? "ru",
      theme: options.theme ?? "light",
      onboarding_completed: !options.newUser,
      bindings: {},
      selected_model: "gigaam-v4",
      debug_mode: false,
      show_whats_new_on_update: false,
      meeting_enabled: options.enabled ?? true,
      meeting_offer_calls: true,
      meeting_auto_start: false,
      meeting_google_link: false,
      meeting_summary_provider_id: "openai",
      meeting_summary_models: {
        openai: "gpt-6.1-sol",
        ollama: "glm-5.2:cloud",
      },
      meeting_cabinet_enabled: cloud !== "off",
      post_process_api_keys: options.noKey
        ? {}
        : { openai: "test", ollama: "test" },
      post_process_providers: [
        {
          id: "openai",
          label: "OpenAI",
          base_url: "https://api.openai.com/v1",
        },
        { id: "ollama", label: "Ollama", base_url: "https://ollama.com/v1" },
      ],
    },
  };
  const log = [];
  const emit = (event, payload) => {
    for (const { handler, id } of listeners.get(event) ?? [])
      callbacks.get(handler)?.({
        event,
        id,
        payload: structuredClone(payload),
      });
  };
  const changed = (id = null) => emit("meetings-changed", { id });
  const find = (id) => {
    const meeting = state.meetings.find(({ item }) => item.id === id);
    if (!meeting) throw "no such meeting";
    return meeting;
  };
  const recorded = () =>
    state.meetings.find(({ item }) => item.state === "recording");
  const status = () => ({
    phase: recorded() ? "recording" : "idle",
    elapsed_secs: state.elapsed,
    popup: state.popup,
  });
  const closePopup = () => {
    state.popup = null;
    emit("meeting-status", status());
    return null;
  };
  /** Like the backend: every real change makes the copy in the cloud old. */
  const edit = (id, change, uploaded = true) => {
    const meeting = find(id);
    const before = JSON.stringify(meeting);
    change(meeting);
    if (JSON.stringify(meeting) === before) return null;
    if (uploaded && meeting.item.cloud === "done") meeting.item.cloud = "old";
    changed(id);
    return null;
  };
  /** Whole words only: "Speaker 1" is not a part of "Speaker 10". */
  const replaceName = (text, before, after) =>
    text.replace(
      new RegExp(`(?<![\\p{L}\\p{N}])${before}(?![\\p{L}\\p{N}])`, "gu"),
      after,
    );
  // What the model writes is saved at its end, or as far as it got when it is
  // stopped; "done" and "read again" come after that.
  const tasks = {};
  const stream = async (kind, id, text, fail, save) => {
    const task = { id, text: "", save };
    tasks[kind] = task;
    const event = `meeting-${kind}`;
    const words = text.split(/(?<= )|(?<=\n)/);
    const stop = fail ? Math.round(words.length / 4) : words.length;
    await wait(300);
    for (let i = 1; i <= stop; i += 3) {
      if (tasks[kind] !== task) return;
      task.text = words.slice(0, i).join("");
      emit(event, { id, text: task.text, done: false, error: null });
      await wait(options.pace ?? 15);
    }
    if (tasks[kind] !== task) return;
    delete tasks[kind];
    task.text = words.slice(0, stop).join("");
    save(task.text, fail);
    const error = fail ? "HTTP 500" : null;
    emit(event, { id, text: task.text, done: true, error });
    changed(id);
  };
  const stop = (kind) => {
    const task = tasks[kind];
    delete tasks[kind];
    if (!task) return null;
    if (task.text) task.save(task.text, false);
    changed(task.id);
    return null;
  };

  let speakerModel = options.speakerModel ?? "ready";
  const commands = {
    get_app_settings: () => state.settings,
    get_default_settings: () => state.settings,
    get_available_microphones: () => [],
    get_available_output_devices: () => [],
    get_available_models: () => options.models ?? [],
    get_history_entries: () => ({ entries: [], has_more: false }),
    get_current_model: () => "",
    is_meeting_supported: () => true,
    is_update_checks_locked: () => true,
    get_meeting_status: status,
    get_speaker_model: () => ({
      name: "Nemotron 3",
      size_mb: 120,
      state: speakerModel,
    }),
    download_speaker_model: async () => {
      speakerModel = "downloading";
      for (const downloaded of [30, 90]) {
        emit("speaker-model-progress", { downloaded, total: 120, error: null });
        await wait(250);
        if (speakerModel !== "downloading") throw "cancelled";
      }
      speakerModel = "ready";
      emit("speaker-model-progress", {
        downloaded: 120,
        total: 120,
        error: null,
      });
      return null;
    },
    cancel_speaker_model_download: () => {
      speakerModel = "missing";
      return null;
    },
    delete_speaker_model: () => {
      speakerModel = "missing";
      return null;
    },
    get_google_status: () => ({
      available: !!state.googleEmail,
      email: state.googleEmail ?? null,
    }),
    update_meeting_settings: ({ patch }) => {
      Object.assign(state.settings, patch);
      return null;
    },
    fetch_post_process_models: ({ providerId }) =>
      providerId === "openai"
        ? ["gpt-6.1-sol", "gpt-6.2-sol", "gpt-6.1-terra"]
        : ["deepseek-v4.1-flash:cloud", "glm-5.2:cloud"],
    list_meetings: ({ query }) => {
      const text = query.toLowerCase();
      return state.meetings.flatMap(({ item, lines }) => {
        if (!text || item.title.toLowerCase().includes(text))
          return [{ item, found: null }];
        const line = lines.find((each) =>
          each.text.toLowerCase().includes(text),
        );
        return line ? [{ item, found: line.text }] : [];
      });
    },
    get_meeting: ({ id }) => find(id),
    open_meeting_window: ({ id }) => {
      state.current = id;
      emit("meeting-window-show", { id });
      return null;
    },
    current_window_meeting: () => state.current,
    resume_meeting: ({ id }) => {
      const meeting = find(id);
      state.elapsed = meeting.item.duration_secs;
      meeting.resumed.push({
        at_ms: meeting.item.duration_secs * 1000,
        at: "2026-12-29T15:12:00+03:00",
      });
      meeting.item.state = "recording";
      changed(id);
      emit("meeting-status", status());
      return null;
    },
    stop_meeting: () => {
      const { item } = recorded();
      item.state = "processing";
      item.duration_secs = Math.max(507, state.elapsed + 30);
      changed(item.id);
      emit("meeting-status", status());
      setTimeout(() => {
        item.state = "ready";
        changed(item.id);
      }, options.processing ?? 1500);
      return null;
    },
    rename_meeting: ({ id, title }) =>
      edit(id, ({ item }) => {
        item.title = title.trim().replace(/\s+/g, " ");
      }),
    set_meeting_place: ({ id, categoryId, team }) =>
      edit(id, ({ item }) => {
        const category = state.categories.find((c) => c.id === categoryId);
        item.category_id = categoryId;
        item.team = category?.team ?? team;
      }),
    rename_meeting_speaker: ({ id, speaker, name }) =>
      edit(id, (meeting) => {
        const before = meeting.speakers[speaker] ?? `Спикер ${speaker}`;
        meeting.speakers[speaker] = name;
        for (const each of [...meeting.notes, ...meeting.chat])
          each.text = replaceName(each.text, before, name);
      }),
    save_meeting_notes: ({ id, notes }) =>
      edit(id, (meeting) => {
        meeting.notes = notes;
      }),
    set_meeting_chat: ({ id, chat }) => {
      delete tasks.answer;
      return edit(id, (meeting) => (meeting.chat = chat), false);
    },
    delete_meeting: ({ id }) => {
      const at = state.meetings.indexOf(find(id));
      state.deleted.set(id, [at, state.meetings.splice(at, 1)[0]]);
      changed(id);
      return null;
    },
    restore_meeting: ({ id }) => {
      const [at, meeting] = state.deleted.get(id);
      state.meetings.splice(at, 0, meeting);
      changed(id);
      return null;
    },
    upload_meeting: ({ id }) => {
      const { item } = find(id);
      item.cloud = "busy";
      changed(id);
      setTimeout(() => {
        item.cloud = "done";
        Object.assign(item, pages(id));
        changed(id);
      }, 600);
      return null;
    },
    reveal_meeting: () => null,
    list_meeting_categories: () => state.categories,
    add_meeting_category: ({ name, team }) => {
      const category = { id: crypto.randomUUID(), name, team };
      state.categories.push(category);
      return category;
    },
    delete_meeting_category: ({ id }) => {
      const at = state.categories.findIndex((c) => c.id === id);
      const own = state.meetings.filter(({ item }) => item.category_id === id);
      for (const { item } of own) item.category_id = null;
      state.dropped = [at, state.categories.splice(at, 1)[0], own];
      changed();
      return null;
    },
    restore_meeting_category: () => {
      const [at, category, own] = state.dropped;
      state.categories.splice(at, 0, category);
      for (const { item } of own) item.category_id = category.id;
      changed();
      return null;
    },
    write_meeting_notes: ({ id }) => {
      const fail = state.fail.notes;
      state.fail.notes = false;
      const until = find(id).item.duration_secs * 1000;
      stream("notes", id, options.notes ?? NOTES, fail, (text, failed) => {
        const meeting = find(id);
        meeting.notes = [
          ...meeting.notes.filter((block) => !block.ai),
          ...parsed(text),
        ];
        meeting.item.title ||= "Запуск нового сайта";
        if (!failed) meeting.notes_until_ms = until;
      });
      return null;
    },
    cancel_meeting_notes: () => stop("notes"),
    ask_meeting: ({ id, question }) => {
      const fail = state.fail.answer;
      state.fail.answer = false;
      const text = options.answer ?? ANSWER;
      const live = find(id).item.state === "recording";
      const known_ms = live ? state.elapsed * 1000 : null;
      stream("answer", id, text, fail, (text, failed) => {
        if (failed) return;
        find(id).chat.push(
          { mine: true, text: question, known_ms },
          { mine: false, text, known_ms },
        );
      });
      return null;
    },
    cancel_meeting_answer: () => stop("answer"),
    accept_meeting_call: closePopup,
    decline_meeting_call: closePopup,
    dismiss_meeting_problem: closePopup,
    start_meeting_question: () => {
      let t = 0;
      state.voice = setInterval(
        () =>
          emit("meeting-question-level", {
            level: ++t > 7 ? 0.25 + Math.random() * 0.75 : 0.1,
          }),
        66,
      );
      return null;
    },
    finish_meeting_question: async () => {
      clearInterval(state.voice);
      await wait(400);
      return state.heard;
    },
    cancel_meeting_question: () => {
      clearInterval(state.voice);
      return null;
    },
    "plugin:event|listen": ({ event, handler }) => {
      const id = nextId++;
      listeners.set(event, [...(listeners.get(event) ?? []), { handler, id }]);
      return id;
    },
    "plugin:event|unlisten": ({ event, eventId }) => {
      listeners.set(
        event,
        (listeners.get(event) ?? []).filter(({ id }) => id !== eventId),
      );
      return null;
    },
    "plugin:event|emit": ({ event, payload }) => emit(event, payload),
    "plugin:window|get_all_windows": () => ["main", "meeting"],
    "plugin:window|is_visible": () => !!state.current,
    "plugin:path|resolve_directory": () => "/Users/test",
    "plugin:macos-permissions|check_accessibility_permission": () =>
      !options.newUser,
    "plugin:macos-permissions|check_microphone_permission": () => true,
  };

  window.__TAURI_INTERNALS__ = {
    metadata: {
      currentWindow: { label: "test" },
      currentWebview: { windowLabel: "test", label: "test" },
    },
    transformCallback: (callback) => {
      const id = nextId++;
      callbacks.set(id, callback);
      return id;
    },
    unregisterCallback: (id) => callbacks.delete(id),
    convertFileSrc: (path) => path,
    invoke: async (command, sent) => {
      // A copy, like on the real way between the page and the app.
      const args = structuredClone(sent ?? {});
      log.push([command, structuredClone(args)]);
      if (state.fail[command]) throw state.fail[command];
      const result = structuredClone(await commands[command]?.(args));
      if (state.slow[command]) await wait(state.slow[command]);
      return result === undefined ? null : result;
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  window.__TAURI_OS_PLUGIN_INTERNALS__ = {
    platform: "macos",
    os_type: "macos",
    family: "unix",
    eol: "\n",
    version: "15",
    arch: "aarch64",
    exe_extension: "",
    locale: "ru-RU",
  };
  Object.defineProperty(navigator, "clipboard", {
    value: {
      writeText: async (text) => {
        if (state.fail.clipboard) throw new Error("no clipboard");
        state.copied.push(text);
      },
    },
  });
  window.mock = {
    state,
    log,
    emit,
    /** A change that did not come from the page. */
    edit,
    called: (name) =>
      log.filter(([command]) => command === name).map(([, args]) => args),
  };
})();
