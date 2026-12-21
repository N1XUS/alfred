// i18n: strict
// valve.controls (open / stop / close, position slider) and update.card (installed vs latest version, release
// notes, install with progress, skip). Firmware installs only when the user presses Install (and confirms).
import { Icon } from "@rivetjs/kit/icon";
import { Button } from "@rivetjs/ui/button";
import { ProgressBar } from "@rivetjs/ui/progress-bar";
import { signal } from "@rivetjs/reactivity";
import { ArrowDown, ArrowUp, Download, ExternalLink, RotateCcw, SkipForward, Square } from "lucide";
import { callService, entityName, isAdmin, isUnavailable } from "../../api/store.ts";
import { confirm } from "../../components/confirm.tsx";
import { entity } from "../../api/ws.ts";
import { EntitySlider } from "../../components/controls.tsx";
import { formatNumber } from "../../lib/format.ts";
import { num } from "../caps.ts";
import { EntityTitle, WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";
import { webUrl } from "../../lib/links.ts";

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

/** HA UpdateEntityFeature.INSTALL. */
export const UPDATE_INSTALL = 1;

/** `in_progress` is a bool (or a percentage on older HA payloads); `update_percentage` the current percent. */
export function updateProgress(a: Record<string, unknown>): { busy: boolean; pct: number | undefined } {
  const p = a.in_progress;
  const pct = num(a.update_percentage) ?? (typeof p === "number" ? p : undefined);
  return { busy: p === true || typeof p === "number", pct };
}

export function UpdatePanel(props: { entityId: string }) {
  const st = entity(props.entityId);
  const a = () => st()?.attributes ?? {};
  const available = () => st()?.state === "on";
  const skipped = () => !!a().skipped_version && a().skipped_version === a().latest_version;
  const progress = () => updateProgress(a());
  // update.* is admin-only on the hub (ADMIN_ENTITY_DOMAINS): install / skip / show again for admins only.
  const canInstall = () => isAdmin() && ((num(a().supported_features) ?? 0) & UPDATE_INSTALL) !== 0 && !isUnavailable(st());
  // Installable: offered, or skipped but still newer than what is installed.
  const offered = () => available() || (skipped() && a().latest_version !== a().installed_version);
  const starting = signal(false);
  const run = (service: string) => void callService("update", service, { entity_id: props.entityId });
  const install = async () => {
    const ok = await confirm({
      title: t("dashboards.widget.update.install_q", { version: String(a().latest_version ?? ""), name: entityName(props.entityId, st()) }),
      body: t("dashboards.widget.update.install_body"),
      confirmLabel: t("dashboards.widget.update.install"),
    });
    if (!ok) return;
    starting.set(true);
    await callService("update", "install", { entity_id: props.entityId });
    starting.set(false);
  };
  return (
    <div class="flex flex-col gap-3">
      {typeof a().title === "string" && a().title !== "" && <p class="text-sm font-medium text-foreground">{String(a().title)}</p>}
      <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
        <dt class="text-muted">{t("dashboards.widget.update.installed")}</dt>
        <dd class="font-mono tabular-nums">{String(a().installed_version ?? "–")}</dd>
        <dt class="text-muted">{t("dashboards.widget.update.latest")}</dt>
        <dd class={["font-mono tabular-nums", available() && "font-semibold text-accent"]}>{String(a().latest_version ?? "–")}</dd>
      </dl>
      {typeof a().release_summary === "string" && a().release_summary !== "" && (
        <p class="max-h-32 overflow-auto whitespace-pre-line text-sm text-muted">{String(a().release_summary)}</p>
      )}
      {progress().busy && (
        <ProgressBar
          aria-label={t("dashboards.widget.update.installing")}
          size="sm"
          value={progress().pct ?? 0}
          isIndeterminate={progress().pct === undefined}
        >
          <div class="flex justify-between text-xs text-muted">
            <span>{t("dashboards.widget.update.installing")}</span>
            {progress().pct !== undefined && <ProgressBar.Output />}
          </div>
          <ProgressBar.Track>
            <ProgressBar.Fill />
          </ProgressBar.Track>
        </ProgressBar>
      )}
      <div class="flex flex-wrap items-center gap-1.5">
        {canInstall() && offered() && !progress().busy && (
          <Button size="sm" variant="primary" isPending={starting()} onPress={install}>
            <Icon icon={Download} size={14} />
            {t("dashboards.widget.update.install")}
          </Button>
        )}
        {isAdmin() && available() && !progress().busy && (
          <Button size="sm" variant="ghost" onPress={() => run("skip")}>
            <Icon icon={SkipForward} size={14} />
            {t("dashboards.widget.update.skip")}
          </Button>
        )}
        {isAdmin() && skipped() && (
          <Button size="sm" variant="ghost" onPress={() => run("clear_skipped")}>
            <Icon icon={RotateCcw} size={14} />
            {t("dashboards.widget.update.show_again")}
          </Button>
        )}
        {webUrl(a().release_url) && (
          <a class="inline-flex items-center gap-1 text-sm text-accent hover:underline" href={webUrl(a().release_url)!} target="_blank" rel="noopener noreferrer">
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
