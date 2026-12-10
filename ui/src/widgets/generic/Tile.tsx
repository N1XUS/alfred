// i18n: strict
// The classic tile (domain default for most entities): icon, name, state and one quick control per domain.
import { domainOf, entityName } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import {
  BrightnessSlider,
  ClimateStepper,
  CoverButtons,
  FanSpeedSlider,
  LockButton,
  MediaButtons,
  NumberControl,
  RunButton,
  SelectControl,
  hasBrightness,
} from "../../components/controls.tsx";
import { formatNumber, formatState, isNumeric } from "../../lib/format.ts";
import { deviceClassLabel, WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { t } from "../../lib/i18n.ts";

export function TileWidget(props: WidgetProps & { widget?: string }) {
  const st = entity(props.entityId);
  const domain = domainOf(props.entityId);
  const isSensorValue = () => domain === "sensor" && !!st() && isNumeric(st()!.state);
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget={props.widget ?? "tile"}>
      <WidgetHeader entityId={props.entityId} subtitle={isSensorValue() ? deviceClassLabel(st()?.attributes.device_class) : formatState(st())} />
      <div class="mt-auto">
        <TileFooter entityId={props.entityId} />
      </div>
    </WidgetFrame>
  );
}

function TileFooter(props: { entityId: string }) {
  const st = entity(props.entityId);
  const domain = domainOf(props.entityId);
  switch (domain) {
    case "light":
      return <div class="h-6">{hasBrightness(st()) && st()?.state === "on" ? <BrightnessSlider state={st} /> : null}</div>;
    case "fan":
      return <FanSpeedSlider state={st} />;
    case "cover":
      return <CoverButtons state={st} />;
    case "climate":
      return (
        <div class="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
          <span class="text-xs text-muted">
            {st()?.attributes.current_temperature !== undefined ? t("dashboards.widget.tile.now", { temp: formatNumber(st()!.attributes.current_temperature!) }) : ""}
          </span>
          <ClimateStepper state={st} />
        </div>
      );
    case "lock":
      return (
        <div>
          <LockButton state={st} />
        </div>
      );
    case "media_player":
      return (
        <div class="flex items-center justify-between gap-2">
          <span class="min-w-0 truncate text-xs text-muted">{st()?.attributes.media_title ?? ""}</span>
          <MediaButtons state={st} />
        </div>
      );
    case "sensor":
      return (
        <div class="flex items-baseline gap-1">
          {st() && isNumeric(st()!.state) ? (
            <>
              <span class="font-display text-2xl font-semibold tabular-nums tracking-tight text-foreground">{formatNumber(st()!.state)}</span>
              <span class="text-sm text-muted">{st()?.attributes.unit_of_measurement ?? ""}</span>
            </>
          ) : (
            <span class="text-lg font-semibold text-foreground">{formatState(st())}</span>
          )}
        </div>
      );
    case "button":
    case "input_button":
    case "scene":
    case "script":
      return (
        <div>
          <RunButton state={st} />
        </div>
      );
    case "select":
    case "input_select":
      return <SelectControl state={st} />;
    case "number":
    case "input_number":
      return <NumberControl state={st} showOutput />;
    case "camera":
      return st()?.attributes.entity_picture && st()?.state !== "unavailable" ? (
        <img
          class="aspect-video w-full rounded-lg object-cover"
          src={String(st()!.attributes.entity_picture)}
          alt={entityName(props.entityId)}
          loading="lazy"
        />
      ) : null;
    case "weather":
      return (
        <div class="flex items-baseline gap-1">
          <span class="font-display text-2xl font-semibold tabular-nums">
            {st()?.attributes.temperature !== undefined ? `${formatNumber(Number(st()!.attributes.temperature))}°` : "–"}
          </span>
          <span class="text-sm text-muted">{st()?.attributes.humidity !== undefined ? t("dashboards.widget.tile.humidity", { pct: formatNumber(Number(st()!.attributes.humidity), 0) }) : ""}</span>
        </div>
      );
    default:
      return null;
  }
}
