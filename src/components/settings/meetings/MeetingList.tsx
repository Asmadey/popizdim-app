import React, { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  commands,
  events,
  type MeetingFound,
  type MeetingItem,
} from "@/bindings";
import { useSettingsStore } from "@/stores/settingsStore";
import { useMeetingStore } from "@/stores/meetingStore";
import {
  attempt,
  copyLink,
  deleteWithUndo,
  inCabinet,
  meetingInWindow,
  openCabinet,
} from "../../meetings/actions";
import { clock, dayOf, lengthOf, nameOf, timeOf } from "../../meetings/format";
import { IconButton, MeetingIcon } from "../../meetings/MeetingIcon";
import { MenuButton, MenuItem } from "../../meetings/Menu";
import { notify } from "../../meetings/Notice";
import { PlaceIcon, PlacePicker } from "../../meetings/PlacePicker";
import {
  inPlace,
  movePlace,
  placeName,
  placeOf,
  placePath,
  readCategories,
  usePlaces,
  type Place,
} from "../../meetings/places";

const TYPING_PAUSE_MS = 150;
const CONTEXT_CHARS = 28;

const FoundPhrase: React.FC<{ text: string; query: string }> = ({
  text,
  query,
}) => {
  const at = text.toLowerCase().indexOf(query.toLowerCase());
  if (at < 0) return <span className="found one">{text}</span>;
  const from = Math.max(0, at - CONTEXT_CHARS);
  const end = at + query.length;
  return (
    <span className="found one">
      {(from ? "…" : "") + text.slice(from, at)}
      <mark>{text.slice(at, end)}</mark>
      {text.slice(end)}
    </span>
  );
};

const LiveTime: React.FC = () => {
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    let base = 0;
    let since = performance.now();
    const show = () => setSeconds(base + (performance.now() - since) / 1000);
    const take = (elapsed: number) => {
      base = elapsed;
      since = performance.now();
      show();
    };
    commands
      .getMeetingStatus()
      .then((status) => take(status.elapsed_secs))
      .catch(() => {});
    const unlisten = events.meetingStatus.listen(({ payload }) => {
      if (payload.phase === "recording") take(payload.elapsed_secs);
    });
    const timer = window.setInterval(show, 250);
    return () => {
      window.clearInterval(timer);
      unlisten.then((fn) => fn());
    };
  }, []);
  return <time>{clock(seconds)}</time>;
};

interface RowMenuProps {
  item: MeetingItem;
  place: Place;
  close: () => void;
  onDelete: () => void;
  onChanged: () => unknown;
}

const RowMenu: React.FC<RowMenuProps> = ({
  item,
  place,
  close,
  onDelete,
  onChanged,
}) => {
  const { t } = useTranslation();
  const [moving, setMoving] = useState(false);
  const { google_url } = item;
  if (moving)
    return (
      <PlacePicker
        value={place}
        close={close}
        onChanged={onChanged}
        onPick={(next) => {
          if (!next) return;
          void movePlace(place, next, async ({ categoryId, team }) => {
            const done = await attempt(
              commands.setMeetingPlace(item.id, categoryId, team),
            );
            await onChanged();
            return !!done;
          });
        }}
      />
    );
  const run = (act: () => unknown) => () => {
    close();
    void act();
  };
  return (
    <>
      <MenuItem
        label={t("meetingWindow.place.move")}
        onClick={() => setMoving(true)}
      />
      <MenuItem
        label={t("meetingWindow.menu.finder")}
        onClick={run(() => attempt(commands.revealMeeting(item.id)))}
      />
      {google_url && (
        <MenuItem
          label={t("meetingWindow.cloud.copyGoogle")}
          onClick={run(async () => {
            if (await copyLink(google_url))
              notify(t("meetingWindow.cloud.linkCopied"));
          })}
        />
      )}
      {inCabinet(item) && (
        <MenuItem
          label={t("meetingWindow.cloud.open")}
          onClick={run(() => openCabinet(item))}
        />
      )}
      <hr />
      <MenuItem
        className="danger"
        label={t("meetingWindow.menu.delete")}
        disabled={item.state === "recording"}
        onClick={run(onDelete)}
      />
    </>
  );
};

interface MeetingRowProps {
  item: MeetingItem;
  found: string | null;
  query: string;
  current: boolean;
  onOpen: () => void;
  onUpload: () => void;
  onDelete: () => void;
  onChanged: () => unknown;
}

const MeetingRow: React.FC<MeetingRowProps> = ({
  item,
  found,
  query,
  current,
  onOpen,
  onUpload,
  onDelete,
  onChanged,
}) => {
  const { t } = useTranslation();
  const categories = usePlaces((state) => state.categories);
  const place = placeOf(item, categories);
  const name = nameOf(item);
  const live = item.state === "recording";
  const busy = item.cloud === "busy";
  const uploaded = item.cloud === "done";
  const cloudLabel = {
    off: "",
    none: t("meetingWindow.cloud.notUploaded"),
    old: t("meetingWindow.cloud.update"),
    failed: t("meetingWindow.cloud.failed"),
    busy: t("meetingWindow.cloud.busy"),
    done: t(
      item.cabinet_url
        ? "meetingWindow.cloud.doneOpen"
        : "meetingWindow.cloud.done",
    ),
  }[item.cloud];

  return (
    <div className={`meet ${current ? "now" : ""}`}>
      <button type="button" className="open" onClick={onOpen}>
        <span className="name one">{name}</span>
        <span className="sub">
          {live ? (
            <>
              <i className="livedot" />
              {t("settings.meetings.list.live")}
              <LiveTime />
            </>
          ) : (
            <>
              {`${timeOf(new Date(item.started_at))} · ${lengthOf(item.duration_secs)}`}
              <span className={`cat ${place.team ? "" : "own"}`}>
                <PlaceIcon place={place} />
                <span className="one">{placeName(place, categories)}</span>
              </span>
              {item.state === "processing" ? (
                <>
                  <span className="spin" />
                  {t("meetingWindow.processing")}
                </>
              ) : item.state === "failed" ? (
                <span className="edits">
                  {t("settings.meetings.list.failed")}
                </span>
              ) : (
                item.cloud === "old" && (
                  <span className="edits">
                    {t("settings.meetings.list.edits")}
                  </span>
                )
              )}
            </>
          )}
        </span>
        {found && query && <FoundPhrase text={found} query={query} />}
      </button>
      {item.cloud !== "off" && (
        // A cross until the cloud has this version, a loader, a green tick.
        <IconButton
          className={`icon cloudbtn ${uploaded ? "up" : ""}`}
          label={cloudLabel}
          icon={busy ? undefined : uploaded ? "cloudok" : "cloudno"}
          aria-busy={busy}
          disabled={live || item.state === "processing"}
          onClick={() => {
            if (busy) return;
            if (uploaded) openCabinet(item);
            else onUpload();
          }}
        >
          <span className="spin" />
        </IconButton>
      )}
      <MenuButton
        className="icon dots"
        label={t("settings.meetings.list.actions", { name })}
        title={t("settings.meetings.list.actions", { name })}
        menu={(close) => (
          <RowMenu
            item={item}
            place={place}
            close={close}
            onDelete={onDelete}
            onChanged={onChanged}
          />
        )}
      >
        <MeetingIcon name="more" />
      </MenuButton>
    </div>
  );
};

export const MeetingList: React.FC = () => {
  const { t } = useTranslation();
  const enabled = useSettingsStore(
    (state) => state.settings?.meeting_enabled ?? false,
  );
  const setTab = useMeetingStore((state) => state.setTab);
  const [query, setQuery] = useState("");
  const [rows, setRows] = useState<MeetingFound[] | null>(null);
  /** What `rows` were found with: the marks belong to it. */
  const [shownQuery, setShownQuery] = useState("");
  const categories = usePlaces((state) => state.categories);
  /** null: every meeting. */
  const [filter, setFilter] = useState<Place | null>(null);
  const [current, setCurrent] = useState<string | null>(null);
  const queryRef = useRef("");
  const requestRef = useRef(0);

  const load = useCallback(async () => {
    const request = ++requestRef.current;
    const text = queryRef.current.trim();
    const [found, open] = await Promise.all([
      attempt(commands.listMeetings(text)),
      meetingInWindow(),
      readCategories(),
    ]);
    if (request !== requestRef.current) return;
    setCurrent(open);
    setRows((old) => found?.data ?? old ?? []);
    setShownQuery(text);
  }, []);

  useEffect(() => {
    let timer = 0;
    const soon = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(load, 50);
    };
    void load();
    const unlisten = [
      events.meetingsChanged.listen(soon),
      events.meetingWindowShow.listen(soon),
    ];
    // The meeting window says nothing when it is closed.
    window.addEventListener("focus", soon);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("focus", soon);
      unlisten.forEach((each) => each.then((fn) => fn()));
    };
  }, [load]);

  const typingRef = useRef(0);
  useEffect(() => () => window.clearTimeout(typingRef.current), []);
  const search = (text: string) => {
    setQuery(text);
    queryRef.current = text;
    window.clearTimeout(typingRef.current);
    typingRef.current = window.setTimeout(load, text ? TYPING_PAUSE_MS : 0);
  };

  if (!rows) return null;

  if (!rows.length && !query.trim() && !shownQuery)
    return (
      <div className="meet-ui meetings-list">
        <div className="empty">
          <span className="tile">
            <MeetingIcon name="users" />
          </span>
          <h2>{t("settings.meetings.list.emptyTitle")}</h2>
          <p>
            {t(
              enabled
                ? "settings.meetings.list.emptyText"
                : "settings.meetings.list.emptyOff",
            )}
          </p>
          {!enabled && (
            <button
              type="button"
              className="btn"
              onClick={() => setTab("settings")}
            >
              {t("settings.meetings.tabs.settings")}
            </button>
          )}
        </div>
      </div>
    );

  // A category that has just been deleted filters nothing.
  const chosen =
    filter?.categoryId && !categories.some(({ id }) => id === filter.categoryId)
      ? null
      : filter;
  const all = t("settings.meetings.list.all");
  const filterPath = chosen ? placePath(chosen, categories) : all;

  const shown = rows.filter(({ item }) =>
    inPlace(placeOf(item, categories), chosen),
  );
  const days: { day: string; rows: MeetingFound[] }[] = [];
  for (const row of shown) {
    const day = dayOf(new Date(row.item.started_at));
    if (days[days.length - 1]?.day !== day) days.push({ day, rows: [] });
    days[days.length - 1].rows.push(row);
  }

  const upload = async (id: string) => {
    const mark = (cloud: MeetingItem["cloud"]) =>
      setRows(
        (old) =>
          old?.map((row) =>
            row.item.id === id ? { ...row, item: { ...row.item, cloud } } : row,
          ) ?? null,
      );
    const before = rows.find((row) => row.item.id === id)?.item.cloud ?? "none";
    mark("busy");
    if (!(await attempt(commands.uploadMeeting(id)))) mark(before);
  };

  const remove = async (item: MeetingItem) => {
    const wasOpen = (await meetingInWindow()) === item.id;
    const done = await deleteWithUndo(item, () => {
      void load();
      if (wasOpen) void attempt(commands.openMeetingWindow(item.id));
    });
    if (done) await load();
  };

  return (
    <div className="meet-ui meetings-list">
      <div className="findbar">
        <label className="find">
          <MeetingIcon name="search" />
          <input
            type="text"
            role="searchbox"
            value={query}
            placeholder={t("settings.meetings.list.search")}
            aria-label={t("settings.meetings.list.searchLabel")}
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => search(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape" && query) search("");
            }}
          />
        </label>
        <MenuButton
          className={`btn filter ${chosen?.team ? "set" : ""}`}
          label={t("settings.meetings.list.filter", { place: filterPath })}
          title={filterPath}
          menu={(close) => (
            <PlacePicker
              all
              value={chosen}
              close={close}
              onPick={setFilter}
              onChanged={load}
            />
          )}
        >
          {chosen && <PlaceIcon place={chosen} />}
          <span className="one">
            {chosen ? placeName(chosen, categories) : all}
          </span>
          <MeetingIcon name="down" />
        </MenuButton>
      </div>

      {days.map(({ day, rows: ofDay }) => (
        <section key={day}>
          <h3>{day}</h3>
          <div className="rows">
            {ofDay.map(({ item, found }) => (
              <MeetingRow
                key={item.id}
                item={item}
                found={found}
                query={shownQuery}
                current={item.id === current}
                onOpen={async () => {
                  if (await attempt(commands.openMeetingWindow(item.id)))
                    setCurrent(item.id);
                }}
                onUpload={() => upload(item.id)}
                onDelete={() => remove(item)}
                onChanged={load}
              />
            ))}
          </div>
        </section>
      ))}

      {!shown.length && (
        <div className="empty">
          <p>
            {shownQuery
              ? t("settings.meetings.list.notFound", { query: shownQuery })
              : t("settings.meetings.list.emptyCategory")}
          </p>
          <button
            type="button"
            className="btn"
            onClick={() => {
              setFilter(null);
              search("");
            }}
          >
            {t("settings.meetings.list.showAll")}
          </button>
        </div>
      )}
    </div>
  );
};
