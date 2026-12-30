import { create } from "zustand";
import { commands, type MeetingCategory, type MeetingItem } from "@/bindings";
import i18n from "@/i18n";
import { attempt } from "./actions";
import { notify } from "./Notice";

/** Where a meeting is kept: a section, or a category of that section. */
export interface Place {
  categoryId: string | null;
  team: boolean;
}

/** The categories of both sections; each window reads them for itself. */
export const usePlaces = create<{ categories: MeetingCategory[] }>(() => ({
  categories: [],
}));

export const readCategories = async (): Promise<void> => {
  const result = await commands.listMeetingCategories().catch(() => null);
  if (result?.status === "ok") usePlaces.setState({ categories: result.data });
};

const COLORS = [
  "#d9488b",
  "#2f8fe0",
  "#c98a00",
  "#2e9e5b",
  "#8a5cf0",
  "#e0662f",
  "#1a9fa8",
  "#6b7280",
];

/** The sum of the uuid's 16 bytes; the cabinet counts it in the same way. */
export const colorOf = (id: string): string => {
  const bytes = id.replace(/-/g, "").match(/../g) ?? [];
  const sum = bytes.reduce((all, byte) => all + (parseInt(byte, 16) || 0), 0);
  return COLORS[sum % COLORS.length];
};

const find = (categories: MeetingCategory[], id: string | null) =>
  categories.find((each) => each.id === id);

export const placeOfCategory = ({ id, team }: MeetingCategory): Place => ({
  categoryId: id,
  team,
});

/** A category that is gone leaves its meetings in the section. */
export const placeOf = (
  item: Pick<MeetingItem, "category_id" | "team">,
  categories: MeetingCategory[],
): Place => {
  const category = find(categories, item.category_id);
  return category
    ? placeOfCategory(category)
    : { categoryId: null, team: item.team };
};

export const samePlace = (a: Place | null, b: Place | null): boolean =>
  a === b || (!!a && !!b && a.categoryId === b.categoryId && a.team === b.team);

/** A section holds the meetings of its categories too; null is everything. */
export const inPlace = (own: Place, place: Place | null): boolean =>
  !place ||
  (place.categoryId === null
    ? own.team === place.team
    : own.categoryId === place.categoryId);

const sectionName = (team: boolean): string =>
  i18n.t(team ? "meetingWindow.place.team" : "meetingWindow.place.personal");

export const placeName = (
  { categoryId, team }: Place,
  categories: MeetingCategory[],
): string => find(categories, categoryId)?.name ?? sectionName(team);

/** "Team › Marketing" */
export const placePath = (
  place: Place,
  categories: MeetingCategory[],
): string => {
  const category = find(categories, place.categoryId);
  return [sectionName(place.team), ...(category ? [category.name] : [])].join(
    " › ",
  );
};

const undoAction = (run: () => void) => ({
  action: { label: i18n.t("meetingWindow.restore"), run },
});

/** `put` writes the place and says whether that worked. */
export const movePlace = async (
  from: Place,
  to: Place,
  put: (place: Place) => Promise<boolean>,
): Promise<void> => {
  if (samePlace(from, to) || !(await put(to))) return;
  const place = placePath(to, usePlaces.getState().categories);
  notify(
    i18n.t("meetingWindow.place.moved", { place }),
    undoAction(() => void put(from)),
  );
};

/** Makes the category, or takes the one that has this name already. */
export const addCategory = async (
  name: string,
  team: boolean,
): Promise<Place | null> => {
  const { categories } = usePlaces.getState();
  const same = categories.find(
    (each) => each.name.toLowerCase() === name.toLowerCase(),
  );
  const category =
    same ?? (await attempt(commands.addMeetingCategory(name, team)))?.data;
  if (!category) return null;
  const known = usePlaces.getState().categories;
  if (!find(known, category.id))
    usePlaces.setState({ categories: [...known, category] });
  return placeOfCategory(category);
};

/** `onChanged` reads again what shows the places of meetings. */
export const removeCategory = async (
  { id, name, team }: MeetingCategory,
  onChanged: () => unknown,
): Promise<void> => {
  if (!(await attempt(commands.deleteMeetingCategory(id)))) return;
  const reread = async () => {
    await readCategories();
    await onChanged();
  };
  await reread();
  notify(
    i18n.t("meetingWindow.place.removed", { name, place: sectionName(team) }),
    undoAction(async () => {
      await attempt(commands.restoreMeetingCategory(id));
      await reread();
    }),
  );
};
