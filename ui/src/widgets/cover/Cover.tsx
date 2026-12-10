// i18n: strict
// cover.position (shade preview + position slider) and cover.tilt (slat tilt). Buttons only for supported features.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { ArrowDown, ArrowUp, ChevronsDown, ChevronsUp, Square } from "lucide";
import { callService, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { EntitySlider } from "../../components/controls.tsx";
import { formatNumber } from "../../lib/format.ts";
import { COVER, coverCanStop, coverHasPosition, feature, hasFeatureInfo, num } from "../caps.ts";
import { WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";

function call(entityId: string, service: string, data: Record<string, unknown> = {}) {
  void callService("cover", service, { entity_id: entityId, ...data });
}

export function CoverPosition(props: WidgetProps) {
  const st = entity(props.entityId);
  const pos = computed(() => num(st()?.attributes.current_position) ?? (st()?.state === "open" ? 100 : 0));
  const disabled = () => isUnavailable(st());
  const can = (name: string, bit: number) => !hasFeatureInfo(st()) || feature(st(), name, bit);
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="cover.position">
      <div class="flex flex-1 gap-3">
        <div class="flex min-w-0 flex-1 flex-col gap-3">
          <WidgetHeader entityId={props.entityId} />
          <div class="mt-auto flex flex-col gap-2">
            {coverHasPosition(st()) && (
              <EntitySlider
                label={t("dashboards.widget.control.position")}
                value={pos}
                showOutput={props.size !== "small"}
                format={(n) => t("dashboards.widget.percent", { pct: formatNumber(n, 0) })}
                disabled={disabled}
                onCommit={(v) => call(props.entityId, "set_cover_position", { position: v })}
              />
            )}
            <div class="flex items-center gap-1.5">
              {can("open", COVER.OPEN) && (
                <Tip label={t("dashboards.widget.control.open")}>
                  <Button isIconOnly size="sm" variant="secondary" aria-label={t("dashboards.widget.control.open")} isDisabled={disabled()} onPress={() => call(props.entityId, "open_cover")}>
                    <Icon icon={ArrowUp} size={16} />
                  </Button>
                </Tip>
              )}
              {coverCanStop(st()) && (
                <Tip label={t("dashboards.widget.control.stop")}>
                  <Button isIconOnly size="sm" variant="secondary" aria-label={t("dashboards.widget.control.stop")} isDisabled={disabled()} onPress={() => call(props.entityId, "stop_cover")}>
                    <Icon icon={Square} size={14} />
                  </Button>
                </Tip>
              )}
              {can("close", COVER.CLOSE) && (
                <Tip label={t("dashboards.widget.control.close")}>
                  <Button isIconOnly size="sm" variant="secondary" aria-label={t("dashboards.widget.control.close")} isDisabled={disabled()} onPress={() => call(props.entityId, "close_cover")}>
                    <Icon icon={ArrowDown} size={16} />
                  </Button>
                </Tip>
              )}
            </div>
          </div>
        </div>
        {props.size !== "small" && (
          <div
            aria-hidden="true"
            class="relative w-16 shrink-0 overflow-hidden rounded-xl border border-separator bg-gradient-to-b from-sky-200 to-sky-50 dark:from-sky-900 dark:to-slate-900"
          >
            <div
              class="absolute inset-x-0 top-0 bg-[repeating-linear-gradient(to_bottom,var(--color-surface-tertiary)_0_6px,var(--color-separator)_6px_7px)] shadow-sm transition-[height] duration-500"
              style={{ height: `${100 - pos()}%` }}
            />
          </div>
        )}
      </div>
    </WidgetFrame>
  );
}

export function CoverTilt(props: WidgetProps) {
  const st = entity(props.entityId);
  const tilt = computed(() => num(st()?.attributes.current_tilt_position) ?? 0);
  const disabled = () => isUnavailable(st());
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="cover.tilt">
      <WidgetHeader entityId={props.entityId} subtitle={t("dashboards.widget.cover.tilt_at", { pct: formatNumber(tilt(), 0) })} />
      <div class="mt-auto flex flex-col gap-2">
        <EntitySlider
          label={t("dashboards.widget.cover.tilt")}
          value={tilt}
          showOutput={props.size !== "small"}
          format={(n) => t("dashboards.widget.percent", { pct: formatNumber(n, 0) })}
          disabled={disabled}
          onCommit={(v) =>
            call(props.entityId, "set_cover_tilt_position", {
              tilt_position: v,
            })
          }
        />
        <div class="flex items-center gap-1.5">
          <Tip label={t("dashboards.widget.cover.open_tilt")}>
            <Button
              isIconOnly
              size="sm"
              variant="secondary"
              aria-label={t("dashboards.widget.cover.open_tilt")}
              isDisabled={disabled()}
              onPress={() => call(props.entityId, "open_cover_tilt")}
            >
              <Icon icon={ChevronsUp} size={16} />
            </Button>
          </Tip>
          <Tip label={t("dashboards.widget.cover.stop_tilt")}>
            <Button
              isIconOnly
              size="sm"
              variant="secondary"
              aria-label={t("dashboards.widget.cover.stop_tilt")}
              isDisabled={disabled()}
              onPress={() => call(props.entityId, "stop_cover_tilt")}
            >
              <Icon icon={Square} size={14} />
            </Button>
          </Tip>
          <Tip label={t("dashboards.widget.cover.close_tilt")}>
            <Button
              isIconOnly
              size="sm"
              variant="secondary"
              aria-label={t("dashboards.widget.cover.close_tilt")}
              isDisabled={disabled()}
              onPress={() => call(props.entityId, "close_cover_tilt")}
            >
              <Icon icon={ChevronsDown} size={16} />
            </Button>
          </Tip>
        </div>
      </div>
    </WidgetFrame>
  );
}
