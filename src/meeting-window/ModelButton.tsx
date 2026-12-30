import React, { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "@/bindings";
import { MeetingIcon } from "@/components/meetings/MeetingIcon";
import { MenuButton, MenuCheck } from "@/components/meetings/Menu";
import { chooseModel, useMeetingWindow } from "./store";
import { readyProviders, summaryOf } from "./summary";

/** With more names than this the menu gets a search field. */
const SHORT_LIST = 12;

// The lists are long and rarely change: asked for once per window.
const cache = new Map<string, string[]>();

const shortName = (model: string) => model.split(":")[0];

const ModelPanel: React.FC<{ close: () => void }> = ({ close }) => {
  const { t } = useTranslation();
  const settings = useMeetingWindow((state) => state.settings);
  const [, redraw] = useState(0);
  const [waiting, setWaiting] = useState(0);
  const [query, setQuery] = useState("");
  const providers = useMemo(
    () =>
      settings ? readyProviders(settings).filter((p) => p.needsModel) : [],
    [settings],
  );
  const current = settings && summaryOf(settings);
  const ids = providers.map((each) => each.providerId).join();

  useEffect(() => {
    let alive = true;
    for (const id of ids
      .split(",")
      .filter((each) => each && !cache.has(each))) {
      setWaiting((n) => n + 1);
      commands
        .fetchPostProcessModels(id)
        .then((result) => {
          if (result.status === "ok") cache.set(id, result.data);
        })
        .catch(() => {})
        .finally(() => {
          if (!alive) return;
          setWaiting((n) => n - 1);
          redraw((n) => n + 1);
        });
    }
    return () => {
      alive = false;
    };
  }, [ids]);

  const text = query.trim().toLowerCase();
  const groups = providers.map((provider) => {
    const names = cache.get(provider.providerId) ?? [];
    return {
      provider,
      // The chosen model is there even before, or without, the list.
      names: [...new Set(provider.model ? [provider.model, ...names] : names)],
    };
  });
  const many = groups.reduce((sum, g) => sum + g.names.length, 0) > SHORT_LIST;

  return (
    <>
      {many && (
        <input
          value={query}
          placeholder={t("meetingWindow.model.find")}
          aria-label={t("meetingWindow.model.find")}
          onChange={(event) => setQuery(event.target.value)}
        />
      )}
      {groups.map(({ provider, names }) => {
        const shown = names.filter((name) => name.toLowerCase().includes(text));
        if (!shown.length) return null;
        return (
          <React.Fragment key={provider.providerId}>
            <h3>{provider.provider}</h3>
            {shown.map((name) => (
              <MenuCheck
                key={name}
                label={shortName(name)}
                on={
                  provider.providerId === current?.providerId &&
                  name === current.model
                }
                onClick={() => {
                  close();
                  void chooseModel(provider.providerId, name);
                }}
              />
            ))}
          </React.Fragment>
        );
      })}
      {waiting > 0 ? (
        <p>{t("settings.meetings.summary.modelLoading")}</p>
      ) : (
        !groups.some((group) => group.names.length) && (
          <p>{t("meetingWindow.model.none")}</p>
        )
      )}
    </>
  );
};

/** The model that writes notes and answers; it is the summary's setting. */
export const ModelButton: React.FC<{ className?: string }> = ({
  className = "model",
}) => {
  const { t } = useTranslation();
  const settings = useMeetingWindow((state) => state.settings);
  if (!settings) return null;
  const { model, provider, needsModel } = summaryOf(settings);
  const name = model
    ? shortName(model)
    : needsModel
      ? t("meetingWindow.model.choose")
      : provider;
  return (
    <MenuButton
      className={className}
      label={t("meetingWindow.model.label", { name: model || name })}
      menu={(close) => <ModelPanel close={close} />}
    >
      <span className="one">{name}</span>
      <MeetingIcon name="down" />
    </MenuButton>
  );
};
