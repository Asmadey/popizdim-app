import React, { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { useMeetingStore } from "@/stores/meetingStore";
import { Button } from "../../ui/Button";
import { Dropdown } from "../../ui/Dropdown";
import { Row, StatusLine } from "./rows";

/** The list of speaker models: choosing one that is not here downloads it. */
export const SpeakerModelRow: React.FC = () => {
  const { t, i18n } = useTranslation();
  const megabytes = (size: number) =>
    new Intl.NumberFormat(i18n.language, {
      style: "unit",
      unit: "megabyte",
      unitDisplay: "short",
    }).format(size);
  const store = useMeetingStore();
  const {
    model,
    modelProgress: progress,
    modelError: error,
    refreshModel,
  } = store;

  useEffect(() => {
    void refreshModel();
  }, [refreshModel]);

  const ready = model?.state === "ready";
  const downloading = !ready && (!!progress || model?.state === "downloading");

  const small = (text: string, onClick: () => void) => (
    <Button
      variant="secondary"
      size="sm"
      className="shrink-0 text-text"
      onClick={onClick}
    >
      {text}
    </Button>
  );

  let status: React.ReactNode = null;
  if (error) {
    status = (
      <StatusLine
        tone="error"
        text={t("settings.meetings.speakers.failed", { error })}
      >
        {small(t("settings.meetings.speakers.retry"), store.downloadModel)}
      </StatusLine>
    );
  } else if (model && downloading) {
    const share =
      progress && progress.total > 0 ? progress.downloaded / progress.total : 0;
    status = (
      <StatusLine>
        <span className="shrink-0 tabular-nums">
          {t("settings.meetings.speakers.downloading", {
            done: Math.round(model.size_mb * share),
            total: megabytes(model.size_mb),
          })}
        </span>
        <div
          role="progressbar"
          aria-label={t("settings.meetings.speakers.progress")}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(share * 100)}
          className="h-1.5 min-w-8 flex-1 overflow-hidden rounded-full bg-text/10"
        >
          <div
            className="h-full bg-background-ui transition-[width]"
            style={{ width: `${share * 100}%` }}
          />
        </div>
        {small(t("settings.meetings.speakers.cancel"), store.cancelDownload)}
      </StatusLine>
    );
  } else if (ready) {
    status = (
      <StatusLine text={t("settings.meetings.speakers.ready")}>
        {small(t("settings.meetings.speakers.delete"), store.deleteModel)}
      </StatusLine>
    );
  } else if (model) {
    status = <StatusLine text={t("settings.meetings.speakers.missing")} />;
  }

  return (
    <div>
      <Row title={t("settings.postProcessing.api.model.title")}>
        {model && (
          <Dropdown
            ariaLabel={t("settings.postProcessing.api.model.title")}
            placeholder={t("settings.meetings.summary.modelChoose")}
            options={[
              {
                value: model.name,
                label: `${model.name} · ${megabytes(model.size_mb)}`,
                tick: ready ? t("settings.meetings.speakers.ready") : undefined,
              },
            ]}
            selectedValue={ready || downloading ? model.name : null}
            onSelect={() => {
              if (!ready && !downloading) void store.downloadModel();
            }}
          />
        )}
      </Row>
      {status}
    </div>
  );
};
