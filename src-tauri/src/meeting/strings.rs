//! Texts the backend shows itself: the tray, the transcript file and error
//! reasons. Russian for a Russian interface, English for the others.

use chrono::{DateTime, Datelike, FixedOffset, Timelike};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ru,
    En,
}

impl Lang {
    pub fn of(app_language: &str) -> Self {
        if app_language.to_ascii_lowercase().starts_with("ru") {
            Self::Ru
        } else {
            Self::En
        }
    }

    fn pick(self, ru: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Ru => ru,
            Self::En => en,
        }
    }
}

macro_rules! texts {
    ($($name:ident: $ru:literal, $en:literal;)*) => {
        impl Lang {
            $(pub fn $name(self) -> &'static str { self.pick($ru, $en) })*
        }
    };
}

texts! {
    start: "Начать запись встречи", "Record Meeting";
    stop: "Завершить запись встречи", "Stop Meeting Recording";
    processing: "Обрабатываем запись…", "Processing the recording…";
    upload_last: "Загрузить последнюю встречу", "Upload Last Meeting";
    show_window: "Показать окно встречи", "Show Meeting Window";
    recent: "Последние встречи", "Recent Meetings";
    all_meetings: "Все встречи…", "All Meetings…";
    no_meetings: "Встреч пока нет", "No meetings yet";
    me: "Я", "Me";
    other: "Собеседник", "Other side";
    speaker: "Спикер", "Speaker";
    notes: "Заметки", "Notes";
    transcript: "Транскрипция", "Transcript";
    report_summary: "Саммари", "Summary";
    participants: "Участники", "Participants";
    report_transcript: "Стенограмма", "Transcript";
    no_speech: "Речь не распознана.", "No speech was recognized.";
    summary_missing: "Саммари не получилось. Транскрипция сохранена.", "The summary failed. The transcript is saved.";
    no_speakers: "Не удалось разделить текст по спикерам.", "The text could not be split by speaker.";
    no_audio: "Аудио не сохранилось. Popizdim попробует ещё раз при следующем запуске.",
        "The audio was not saved. Popizdim will try again at the next launch.";
    interrupted: "Запись прервалась", "The recording was interrupted";
    not_started: "Запись не началась", "The recording did not start";
    quit_title: "Идёт запись встречи", "A meeting is being recorded";
    quit_text: "Если выйти, запись остановится. Popizdim обработает её при следующем запуске.",
        "Quitting stops the recording. Popizdim will process it at the next launch.";
    quit_yes: "Выйти", "Quit";
    quit_no: "Продолжить запись", "Keep Recording";
    already_recording: "Встреча уже записывается", "A meeting is already being recorded";
    not_recording: "Встреча не записывается", "No meeting is being recorded";
    turned_off: "Запись встреч выключена в настройках", "Meeting recording is off in the settings";
    unsupported: "Для записи встреч нужна macOS 14.2 или новее", "Recording meetings needs macOS 14.2 or later";
    nothing_to_upload: "Нет встречи для загрузки", "There is no meeting to upload";
    no_file: "Файл транскрипции не найден", "The transcript file was not found";
    crashed_often: "Обработка несколько раз прервалась. Исходный звук сохранён.",
        "Processing was interrupted several times. The original sound is kept.";
    no_meeting: "Встреча не найдена. Возможно, её папку удалили или диск отключён.",
        "The meeting was not found. Its folder may be deleted, or its drive is not connected.";
    busy_meeting: "Встреча ещё записывается или обрабатывается", "The meeting is still being recorded or processed";
    not_restored: "Не удалось вернуть встречу. Её папка в Корзине, верните её в Finder.",
        "The meeting could not be restored. Its folder is in the Trash; put it back in Finder.";
    no_category: "Такой категории нет", "There is no such category";
    bad_category: "Название категории: от 1 до 60 символов", "A category name has 1 to 60 characters";
    too_many_categories: "Категорий слишком много", "There are too many categories";
    no_cloud: "Подключите облако в настройках встреч", "Connect a cloud in the meeting settings";
    no_model: "Выберите провайдера и модель для заметок в настройках встреч", "Choose a provider and a model for notes in the meeting settings";
    no_question: "Вопрос пустой", "The question is empty";
    busy_answer: "Модель ещё отвечает на прошлый вопрос", "The model is still answering the previous question";
    microphone_busy: "Микрофон занят диктовкой или обрабатывается файл. Попробуйте чуть позже.",
        "Dictation or a file is using the microphone or the model. Try again in a moment.";
    no_microphone: "Микрофон не включился. Проверьте доступ в настройках macOS.",
        "The microphone did not start. Check its access in the macOS settings.";
    no_speech_model: "Не выбрана модель распознавания речи", "No speech recognition model is chosen";
    not_recognized: "Не удалось распознать вопрос", "The question could not be recognized";
    cabinet_no_url: "Укажите адрес кабинета", "Enter the address of the cabinet";
    cabinet_bad_url: "Адрес кабинета записан неверно", "The address of the cabinet is not valid";
    cabinet_needs_https: "Адрес кабинета должен начинаться с https://", "The address of the cabinet must start with https://";
    cabinet_no_key: "Укажите секретный ключ кабинета", "Enter the secret key of the cabinet";
    cabinet_wrong_key: "Кабинет не принял ключ", "The cabinet did not accept the key";
    cabinet_too_large: "Встреча слишком большая для кабинета", "The meeting is too large for the cabinet";
    cabinet_invalid: "Кабинет не принял данные встречи", "The cabinet did not accept the meeting";
    cabinet_error: "Кабинет ответил ошибкой", "The cabinet answered with an error";
    offline: "Нет связи", "No connection";
    google_reconnect: "Google просит войти заново: подключите аккаунт в настройках",
        "Google asks to sign in again: connect the account in the settings";
    google_error: "Google ответил ошибкой", "Google answered with an error";
    google_not_opened: "Документ загружен, но не открыт по ссылке", "The document is uploaded but not opened to anyone with the link";
    google_not_closed: "Документ загружен, но всё ещё открыт по ссылке", "The document is uploaded but still open to anyone with the link";
}

impl Lang {
    /// "Встреча 29 декабря, 14:30".
    pub fn default_title(self, at: &DateTime<FixedOffset>) -> String {
        let time = format!("{:02}:{:02}", at.hour(), at.minute());
        match self {
            Self::Ru => format!("Встреча {}, {time}", self.day(at)),
            Self::En => format!("Meeting {}, {time}", self.day(at)),
        }
    }

    fn day(self, at: &DateTime<FixedOffset>) -> String {
        const RU: [&str; 12] = [
            "января",
            "февраля",
            "марта",
            "апреля",
            "мая",
            "июня",
            "июля",
            "августа",
            "сентября",
            "октября",
            "ноября",
            "декабря",
        ];
        match self {
            Self::Ru => format!("{} {}", at.day(), RU[at.month0() as usize]),
            Self::En => at.format("%B %-d").to_string(),
        }
    }

    /// "29 декабря 2026, 14:30 · 42 мин".
    pub fn subtitle(self, at: &DateTime<FixedOffset>, duration_secs: u32) -> String {
        let minutes = duration_secs.div_ceil(60).max(1);
        let (h, m) = (minutes / 60, minutes % 60);
        let (hours, mins) = match self {
            Self::Ru => ("ч", "мин"),
            Self::En => ("h", "min"),
        };
        let length = match (h, m) {
            (0, m) => format!("{m} {mins}"),
            (h, 0) => format!("{h} {hours}"),
            (h, m) => format!("{h} {hours} {m} {mins}"),
        };
        let separator = match self {
            Self::Ru => " ",
            Self::En => ", ",
        };
        format!(
            "{}{separator}{}, {:02}:{:02} · {length}",
            self.day(at),
            at.year(),
            at.hour(),
            at.minute()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_subtitles() {
        let at = DateTime::parse_from_rfc3339("2026-12-29T14:30:00+03:00").unwrap();
        assert_eq!(Lang::Ru.default_title(&at), "Встреча 29 декабря, 14:30");
        assert_eq!(Lang::En.default_title(&at), "Meeting December 29, 14:30");
        assert_eq!(
            Lang::Ru.subtitle(&at, 2520),
            "29 декабря 2026, 14:30 · 42 мин"
        );
        assert_eq!(
            Lang::En.subtitle(&at, 7260),
            "December 29, 2026, 14:30 · 2 h 1 min"
        );
        assert_eq!(Lang::of("ru-RU"), Lang::Ru);
        assert_eq!(Lang::of("de"), Lang::En);
    }
}
