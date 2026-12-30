import React from "react";
import { useTranslation } from "react-i18next";
import { MenuButton } from "@/components/meetings/Menu";
import { PlaceIcon, PlacePicker } from "@/components/meetings/PlacePicker";
import {
  placeName,
  placeOf,
  placePath,
  usePlaces,
} from "@/components/meetings/places";
import { moveThisMeeting, rereadMeeting, useMeetingWindow } from "./store";

export const PlaceMenu: React.FC = () => {
  const { t } = useTranslation();
  const categories = usePlaces((state) => state.categories);
  const item = useMeetingWindow((state) => state.meeting?.item);
  if (!item) return null;
  const place = placeOf(item, categories);
  const path = placePath(place, categories);
  return (
    <MenuButton
      className={`chip ${place.team ? "set" : ""}`}
      label={t("meetingWindow.place.label", { place: path })}
      title={path}
      menu={(close) => (
        <PlacePicker
          value={place}
          close={close}
          onPick={(next) => next && void moveThisMeeting(next)}
          onChanged={rereadMeeting}
        />
      )}
    >
      <PlaceIcon place={place} />
      <span className="one">{placeName(place, categories)}</span>
    </MenuButton>
  );
};
