// i18n: strict
// valve.controls (open / stop / close, position slider) and update.card (installed vs latest version, skip).
import { Icon } from "@rivetjs/kit/icon";
import { Button } from "@rivetjs/ui/button";
import { ArrowDown, ArrowUp, ExternalLink, RotateCcw, SkipForward, Square } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { EntitySlider } from "../../components/controls.tsx";
import { formatNumber } from "../../lib/format.ts";
import { num } from "../caps.ts";
import { EntityTitle, WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";

/** HA ValveEntityFeature: OPEN 1, CLOSE 2, SET_POSITION 4, STOP 8 (missing = open/close). */
const valveFeatures = (f: unknown) => num(f) ?? 3;

export function ValveControls(props: { entityId: string; size?: "sm" | "md" }) {
  const st = entity(props.entityId);
  const f = () => valveFeatures(st()?.attributes.supported_features);
  const run = (service: string, data: Record<string, unknown> = {}) => void callService("valve", service, { entity_id: props.entityId, ...data });
  const disabled = () => isUnavailable(st());
  return (
    <div class="flex flex-col gap-3">
      <div class="flex items-center gap-1.5">
        <Button size={props.size ?? "sm"} variant="secondary" isDisabled={disabled() || st()?.state === "open"} onPress={() => run("open_valve")}>
          <Icon icon={ArrowUp} size={14} />
          {t("dashboards.widget.control.open")}
        </Button>
        {f() & 8 ? (
          <Tip label={t("dashboards.widget.control.stop")}>
            <Button size={props.size ?? "sm"} variant="secondary" isIconOnly aria-label={t("dashboards.widget.control.stop")} isDisabled={disabled()} onPress={() => run("stop_valve")}>
              <Icon icon={Square} size={12} />
            </Button>
          </Tip>
        ) : null}
        <Button size={props.size ?? "sm"} variant="secondary" isDisabled={disabled() || st()?.state === "closed"} onPress={() => run("close_valve")}>
          <Icon icon={ArrowDown} size={14} />
          {t("dashboards.widget.control.close")}
        </Button>
      </div>
      {(f() & 4 || num(st()?.attributes.current_position) !== undefined) && (
        <EntitySlider
          label={t("dashboards.widget.control.position")}
          value={() => num(st()?.attributes.current_position) ?? 0}
          showOutput
          format={(n) => t("dashboards.widget.percent", { pct: formatNumber(n, 0) })}
          disabled={disabled}
          onCommit={(v) => run("set_valve_position", { position: v })}
        />
      )}
    </div>
  );
}

export function ValveWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="valve.controls">
      <WidgetHeader entityId={props.entityId} showToggle={false} />
      <div class="mt-auto">
        <ValveControls entityId={props.entityId} />
      </div>
    </WidgetFrame>
  );
}

export function UpdatePanel(props: { entityId: string }) {
  const st = entity(props.entityId);
  const a = () => st()?.attributes ?? {};
  const available = () => st()?.state === "on";
  const skipped = () => !!a().skipped_version && a().skipped_version === a().latest_version;
  const run = (service: string) => void callService("update", service, { entity_id: props.entityId });
  return (
    <div class="flex flex-col gap-3">
      <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
        <dt class="text-muted">{t("dashboards.widget.update.installed")}</dt>
        <dd class="font-mono tabular-nums">{String(a().installed_version ?? "–")}</dd>
        <dt class="text-muted">{t("dashboards.widget.update.latest")}</dt>
        <dd class={["font-mono tabular-nums", available() && "font-semibold text-accent"]}>{String(a().latest_version ?? "–")}</dd>
      </dl>
      <div class="flex flex-wrap items-center gap-1.5">
        {available() && (
          <Button size="sm" variant="ghost" onPress={() => run("skip")}>
            <Icon icon={SkipForward} size={14} />
            {t("dashboards.widget.update.skip")}
          </Button>
        )}
        {skipped() && (
          <Button size="sm" variant="ghost" onPress={() => run("clear_skipped")}>
            <Icon icon={RotateCcw} size={14} />
            {t("dashboards.widget.update.show_again")}
          </Button>
        )}
        {typeof a().release_url === "string" && (
          <a class="inline-flex items-center gap-1 text-sm text-accent hover:underline" href={String(a().release_url)} target="_blank" rel="noopener noreferrer">
            {t("dashboards.widget.update.release_notes")}
            <Icon icon={ExternalLink} size={12} class="rtl:-scale-x-100" />
          </a>
        )}
      </div>
    </div>
  );
}

export function UpdateWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="update.card">
      <EntityTitle entityId={props.entityId} />
      <div class="mt-auto">
        <UpdatePanel entityId={props.entityId} />
      </div>
    </WidgetFrame>
  );
}
