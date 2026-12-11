// i18n: strict
// Widget-based answer cards (lazy chunk), reusing the dashboard widgets: camera snapshot (authenticated picture
// proxy of the entity state; tap opens the camera dialog), weather forecast, calendar agenda for the asked range,
// price bars with a cheapest window marked, and the media player's now-playing card with its controls.
import type { AnswerHint } from "../../api/hints.ts";
import { timeOnly } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { CameraSnapshotWidget } from "../../widgets/camera/Snapshot.tsx";
import { Agenda } from "../../widgets/helpers/Calendar.tsx";
import { MediaFull } from "../../widgets/media/Media.tsx";
import { EntityTitle, WidgetFrame, WidgetHeader } from "../../widgets/parts.tsx";
import { PriceBars } from "../../widgets/sensor/Prices.tsx";
import { WeatherForecast } from "../../widgets/weather/Forecast.tsx";
import { CARD } from "./AnswerCards.tsx";

type WidgetHint = Extract<AnswerHint, { kind: "camera" | "agenda" | "weather" | "prices" | "media" }>;

export function AnswerWidget(props: { hint: WidgetHint }) {
  return <div class={CARD}>{render(props.hint)}</div>;
}

function render(h: WidgetHint) {
  switch (h.kind) {
    case "camera":
      return <CameraSnapshotWidget entityId={h.entity_id} size="medium" options={{ interval: 10 }} />;
    case "weather":
      return <WeatherForecast entityId={h.entity_id} size="medium" options={{ days: 5 }} />;
    case "media":
      return <MediaFull entityId={h.entity_id} size="medium" options={{ show_artwork: true }} />;
    case "agenda":
      return (
        <WidgetFrame entityId={h.entity_id} size="medium" widget="calendar.agenda">
          <EntityTitle entityId={h.entity_id} />
          <Agenda entityId={h.entity_id} start={h.start} end={h.end} maxHeight="max-h-[12rem]" />
        </WidgetFrame>
      );
    case "prices":
      return (
        <WidgetFrame entityId={h.entity_id} size="medium" widget="sensor.prices">
          <WidgetHeader entityId={h.entity_id} />
          <PriceBars entityId={h.entity_id} tomorrow window={h.window} />
          {h.window && <p class="text-xs text-muted">{t("chat.cards.price_window", { start: timeOnly(h.window.start), end: timeOnly(h.window.end) })}</p>}
        </WidgetFrame>
      );
  }
}
