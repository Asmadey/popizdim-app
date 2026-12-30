import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands, type MeetingCategory, type MeetingItem } from "@/bindings";
import { IconButton, MeetingIcon } from "./MeetingIcon";
import {
  addCategory,
  colorOf,
  inPlace,
  placeName,
  placeOf,
  placeOfCategory,
  removeCategory,
  samePlace,
  usePlaces,
  type Place,
} from "./places";

const NAME_LIMIT = 40;
const SECTIONS: Place[] = [
  { categoryId: null, team: false },
  { categoryId: null, team: true },
];

/** null is every meeting. */
export const PlaceIcon: React.FC<{ place: Place | null }> = ({ place }) => (
  <span
    className="pi"
    style={place?.categoryId ? { color: colorOf(place.categoryId) } : undefined}
  >
    <MeetingIcon
      name={
        !place
          ? "grid"
          : place.categoryId
            ? "tag"
            : place.team
              ? "users"
              : "lock"
      }
    />
  </span>
);

/** The bin asks first: a red "no" on its left, a green tick on its right. */
const Bin: React.FC<{
  name: string;
  asking: boolean;
  setAsking: (asking: boolean) => void;
  onRemove: () => void;
}> = ({ name, asking, setAsking, onRemove }) => {
  const { t } = useTranslation();
  const ref = useRef<HTMLSpanElement>(null);
  const change = (next: boolean) => {
    setAsking(next);
    // The button that was pressed is gone: the first of the new ones is next.
    requestAnimationFrame(() => ref.current?.querySelector("button")?.focus());
  };
  return (
    <span
      ref={ref}
      className="conf"
      // The menu leaves this Escape to the question.
      data-own-escape={asking || undefined}
      onKeyDown={(event) => {
        if (event.key !== "Escape" || !asking) return;
        event.stopPropagation();
        change(false);
      }}
      onBlur={(event) => {
        const next = event.relatedTarget;
        if (next && !event.currentTarget.contains(next)) setAsking(false);
      }}
    >
      {asking ? (
        <>
          <IconButton
            key="no"
            className="icon no"
            icon="ban"
            label={t("meetingWindow.place.keep")}
            onClick={() => change(false)}
          />
          <IconButton
            key="yes"
            className="icon yes"
            icon="check"
            label={t("meetingWindow.place.confirmRemove", { name })}
            onClick={onRemove}
          />
        </>
      ) : (
        <IconButton
          key="bin"
          className="icon bin"
          icon="trash"
          label={t("meetingWindow.place.remove", { name })}
          onClick={() => change(true)}
        />
      )}
    </span>
  );
};

const NewCategory: React.FC<{
  startName: string;
  startTeam: boolean;
  onCreate: (name: string, team: boolean) => void;
}> = ({ startName, startTeam, onCreate }) => {
  const { t } = useTranslation();
  const [name, setName] = useState(startName);
  const [team, setTeam] = useState(startTeam);
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => field.current?.focus(), []);
  const create = () => {
    if (name.trim()) onCreate(name.trim(), team);
    else field.current?.focus();
  };
  return (
    <div className="pform">
      <h3>{t("meetingWindow.place.add")}</h3>
      <input
        ref={field}
        value={name}
        maxLength={NAME_LIMIT}
        placeholder={t("meetingWindow.place.name")}
        aria-label={t("meetingWindow.place.nameLabel")}
        onChange={(event) => setName(event.target.value)}
        onKeyDown={(event) => {
          if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
          // Or the button that gets the focus back would be pressed by it.
          event.preventDefault();
          create();
        }}
      />
      <div
        className="seg"
        role="group"
        aria-label={t("meetingWindow.place.where")}
      >
        {SECTIONS.map((section) => (
          <button
            key={String(section.team)}
            type="button"
            aria-pressed={section.team === team}
            onClick={() => setTeam(section.team)}
          >
            <MeetingIcon name={section.team ? "users" : "lock"} />
            <span>{placeName(section, [])}</span>
          </button>
        ))}
      </div>
      <p>
        {t(team ? "meetingWindow.place.forTeam" : "meetingWindow.place.forYou")}
      </p>
      <button type="button" className="btn primary" onClick={create}>
        <span>{t("meetingWindow.place.create")}</span>
      </button>
    </div>
  );
};

interface PlacePickerProps {
  value: Place | null;
  /** With "all meetings" on top: for a filter. */
  all?: boolean;
  close: () => void;
  onPick: (place: Place | null) => void;
  /** A category was deleted or came back: its meetings have moved. */
  onChanged: () => unknown;
}

/** "Personal" and "Team" with their categories. Goes into a `MenuButton`. */
export const PlacePicker: React.FC<PlacePickerProps> = ({
  value,
  all,
  close,
  onPick,
  onChanged,
}) => {
  const { t } = useTranslation();
  const categories = usePlaces((state) => state.categories);
  const [query, setQuery] = useState("");
  const [creating, setCreating] = useState(false);
  const [asking, setAsking] = useState<string | null>(null);
  const [items, setItems] = useState<MeetingItem[] | null>(null);
  const search = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);

  useEffect(() => {
    search.current?.focus({ preventScroll: true });
    list.current
      ?.querySelector('[aria-pressed="true"]')
      ?.scrollIntoView({ block: "nearest" });
    let here = true;
    // Always of all meetings, whatever is searched for in the list.
    commands
      .listMeetings("")
      .then((found) => {
        if (here && found.status === "ok")
          setItems(found.data.map(({ item }) => item));
      })
      .catch(() => {});
    return () => {
      here = false;
    };
  }, []);

  const pick = (place: Place | null) => {
    close();
    onPick(place);
  };

  if (creating)
    return (
      <div className="places">
        <NewCategory
          startName={query.trim()}
          startTeam={value?.team ?? false}
          onCreate={async (name, team) => {
            close();
            const place = await addCategory(name, team);
            if (place) onPick(place);
          }}
        />
      </div>
    );

  const row = (place: Place | null, name: string) => {
    const on = samePlace(place, value);
    return (
      <button
        type="button"
        className={`prow ${place?.categoryId ? "sub" : ""}`}
        aria-pressed={on}
        onClick={() => pick(place)}
      >
        <PlaceIcon place={place} />
        <span className="one">{name}</span>
        {on ? (
          <span className="tick">
            <MeetingIcon name="check" />
          </span>
        ) : (
          <small>
            {
              items?.filter((item) => inPlace(placeOf(item, categories), place))
                .length
            }
          </small>
        )}
      </button>
    );
  };

  const text = query.trim().toLowerCase();
  const fits = (name: string) => name.toLowerCase().includes(text);
  const categoryRow = (category: MeetingCategory) => (
    <div
      key={category.id}
      className={`catrow ${asking === category.id ? "asking" : ""}`}
    >
      {row(placeOfCategory(category), category.name)}
      <Bin
        name={category.name}
        asking={asking === category.id}
        setAsking={(next) => setAsking(next ? category.id : null)}
        onRemove={() => {
          close();
          void removeCategory(category, onChanged);
        }}
      />
    </div>
  );
  const sections = SECTIONS.map((section) => ({
    section,
    name: placeName(section, []),
    own: categories.filter(
      (each) => each.team === section.team && fits(each.name),
    ),
  })).filter(({ name, own }) => own.length || fits(name));
  const withAll = all && !text;

  return (
    <div className="places">
      <label className="pfind">
        <input
          ref={search}
          value={query}
          placeholder={t("meetingWindow.place.find")}
          aria-label={t("meetingWindow.place.find")}
          autoComplete="off"
          spellCheck={false}
          onChange={(event) => setQuery(event.target.value)}
        />
        <MeetingIcon name="search" />
      </label>
      <div ref={list} className="plist">
        {withAll && row(null, t("settings.meetings.list.all"))}
        {sections.map(({ section, name, own }, i) => (
          <React.Fragment key={String(section.team)}>
            {(withAll || i > 0) && <hr />}
            {row(section, name)}
            {own.map(categoryRow)}
          </React.Fragment>
        ))}
        {!sections.length && <p>{t("meetingWindow.place.missing")}</p>}
      </div>
      <div className="pfoot">
        <button
          type="button"
          className="prow make"
          onClick={() => setCreating(true)}
        >
          <MeetingIcon name="folderplus" />
          <span>{t("meetingWindow.place.add")}</span>
        </button>
      </div>
    </div>
  );
};
