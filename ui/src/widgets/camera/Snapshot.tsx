// i18n: strict
// camera.snapshot widget and the shared pieces of camera views: auto-refreshing snapshot (entity_picture + cache-busting
// counter, paused while the page is hidden), "camera off" placeholder, caption bar and the edge-to-edge widget frame.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { VideoOff } from "lucide";
import { cameraLive, pictureUrl } from "../../api/camera.ts";
import { entityName } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { openEntity } from "../../components/entityDialog.ts";
import { formatState } from "../../lib/format.ts";
import { WidgetFrame } from "../parts.tsx";
import type { WidgetProps, WidgetSize } from "../types.ts";
import { t } from "../../lib/i18n.ts";

export const FIT = { cover: "absolute inset-0 h-full w-full object-cover", contain: "absolute inset-0 h-full w-full object-contain" };

/** Placeholder when the camera is off / unavailable / has no picture. */
export function CameraOff(props: { entityId: string; compact?: boolean }) {
  const st = entity(props.entityId);
  return (
    <div class="absolute inset-0 flex flex-col items-center justify-center gap-1.5 bg-neutral-900 text-neutral-400">
      <Icon icon={VideoOff} size={props.compact ? 22 : 30} />
      {!props.compact && <span class="text-xs">{st()?.state === "off" ? t("dashboards.widget.camera.camera_off") : formatState(st())}</span>}
    </div>
  );
}

/** Snapshot that refreshes every `interval` seconds while the page is visible (entity_picture + cache-busting counter). */
export function CameraSnapshot(props: { entityId: string; interval: number; fit?: "cover" | "contain"; paused?: boolean }) {
  const st = entity(props.entityId);
  const bust = signal(0);
  const failed = signal(false);
  clientEffect(() => {
    const ms = Math.max(1, Number(props.interval) || 10) * 1000;
    const tick = () => {
      if (document.visibilityState !== "visible") return;
      failed.set(false);
      bust.set(Date.now());
    };
    tick();
    if (props.paused) return;
    const id = setInterval(tick, ms);
    document.addEventListener("visibilitychange", tick);
    return () => {
      clearInterval(id);
      document.removeEventListener("visibilitychange", tick);
    };
  });
  const url = computed(() => (bust() && cameraLive(st()) ? pictureUrl(st(), bust()) : undefined));
  // Branch on a boolean so a refresh only swaps `src` (no new <img>, no flash).
  const shown = computed(() => !!url() && !failed());
  return (
    <>
      {shown() ? (
        <img
          class={FIT[props.fit ?? "cover"]}
          src={url()}
          alt={entityName(props.entityId)}
          onLoad={() => failed.set(false)}
          onError={() => failed.set(true)}
        />
      ) : bust() || !cameraLive(st()) ? (
        <CameraOff entityId={props.entityId} />
      ) : null}
    </>
  );
}

// ---------- widgets ----------

const MEDIA_BOX: Record<WidgetSize, string> = {
  small: "min-h-[8.5rem]",
  medium: "aspect-video",
  large: "min-h-[18rem]",
};

/** Name + state over the bottom of the picture; opens the detail dialog. */
export function CaptionBar(props: { entityId: string }) {
  const st = entity(props.entityId);
  return (
    <button
      type="button"
      class="absolute inset-x-0 bottom-0 flex items-end justify-between gap-2 bg-gradient-to-t from-black/75 to-transparent px-3 pb-2 pt-6 text-start outline-none focus-visible:ring-2 focus-visible:ring-focus"
      onClick={() => openEntity(props.entityId)}
    >
      <span class="min-w-0 truncate text-sm font-medium text-white">{entityName(props.entityId, st())}</span>
      <span class="shrink-0 text-xs text-white/75">{formatState(st())}</span>
    </button>
  );
}

export function CameraFrame(props: WidgetProps & { widget: string; children?: Content }) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget={props.widget} class="gap-0! p-0!">
      <div class={["relative w-full flex-1 overflow-hidden bg-neutral-900", MEDIA_BOX[props.size]]}>{props.children}</div>
    </WidgetFrame>
  );
}

/** camera.snapshot: still image refreshed every `interval` seconds. */
export function CameraSnapshotWidget(props: WidgetProps) {
  return (
    <CameraFrame {...props} widget="camera.snapshot">
      <button type="button" class="absolute inset-0 outline-none" aria-label={t("dashboards.widget.parts.open", { name: entityName(props.entityId) })} onClick={() => openEntity(props.entityId)}>
        <CameraSnapshot entityId={props.entityId} interval={Number(props.options.interval ?? 10)} paused={props.preview} />
      </button>
      <CaptionBar entityId={props.entityId} />
    </CameraFrame>
  );
}
