// i18n: strict
// Live camera view: player (WebRTC → MSE → MJPEG → snapshot, see player.ts) with mode badge, mute, reconnect and the
// PTZ overlay, plus the `camera.live` widget.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Pick } from "../../components/Pick.tsx";
import { Spinner } from "@rivetjs/ui/spinner";
import { Status } from "@rivetjs/ui/status";
import { ChevronDown, ChevronLeft, ChevronRight, ChevronUp, RefreshCw, Volume2, VolumeX, ZoomIn, ZoomOut } from "lucide";
import { cameraLive, hasPtz, pictureUrl, ptzPresets, streamTypes, type StreamType } from "../../api/camera.ts";
import { callService, entityName } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { FIELD } from "../../components/common.tsx";
import type { IconData } from "../../lib/icons.ts";
import type { WidgetProps } from "../types.ts";
import { CameraPlayer, MODE_LABEL, type PlayerStatus } from "./player.ts";
import { CameraFrame, CameraOff, CameraSnapshot, CaptionBar, FIT } from "./Snapshot.tsx";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";

const PILL = "pointer-events-none flex items-center gap-1.5 rounded-full bg-black/55 px-2 py-0.5 text-[11px] font-medium text-white backdrop-blur-sm";

/** Live player + overlay (mode badge, mute, reconnect, PTZ). Fills its positioned parent. */
export function CameraLive(props: {
  entityId: string;
  fit?: "cover" | "contain";
  showPtz?: boolean;
  compact?: boolean;
  snapshotInterval?: number;
  /** Shown in the mode badge (widgets with PTZ have no caption bar). */
  label?: string;
}) {
  const st = entity(props.entityId);
  const box = ref<HTMLDivElement>();
  const status = signal<PlayerStatus>({ mode: null, phase: "connecting" });
  const muted = signal(true);
  let player: CameraPlayer | null = null;
  // Restart only when the camera goes on/off or its stream types change (not on every token rotation).
  const key = computed(() => (cameraLive(st()) ? streamTypes(st()).join(",") : ""));
  clientEffect(() => {
    const el = box();
    const k = key();
    if (!el || !k) return;
    const p = new CameraPlayer({
      entityId: untrack(() => props.entityId),
      container: el,
      types: k.split(",") as StreamType[],
      snapshotUrl: (b) => pictureUrl(untrack(st), b),
      snapshotInterval: (untrack(() => props.snapshotInterval) ?? 2) * 1000,
      muted: untrack(muted),
      mediaClass: FIT[untrack(() => props.fit) ?? "cover"],
      onStatus: (s) => status.set(s),
    });
    player = p;
    p.start();
    return () => {
      p.stop();
      if (player === p) player = null;
    };
  });
  const isVideo = () => status().mode === "web_rtc" || status().mode === "mse";
  return (
    <>
      <div ref={box} class="absolute inset-0 bg-neutral-950" />
      {!cameraLive(st()) && <CameraOff entityId={props.entityId} compact={props.compact} />}
      {cameraLive(st()) && (
        <>
          <div class="absolute start-2 top-2 flex items-center gap-1.5">
            <span class={PILL} data-camera-mode={status().mode ?? ""} title={status().error}>
              <Status size="sm" color={status().phase === "playing" ? "success" : status().phase === "retrying" ? "danger" : "warning"} aria-hidden="true" />
              {props.label ? `${props.label} · ` : ""}
              {status().mode === "snapshot" ? t("dashboards.widget.camera.snapshot") : status().mode ? MODE_LABEL[status().mode!] : t("dashboards.widget.camera.connecting")}
            </span>
          </div>
          {status().phase === "connecting" && !props.compact && (
            <div class="pointer-events-none absolute inset-0 flex items-center justify-center">
              <Spinner size="md" class="text-white" />
            </div>
          )}
          {status().phase === "retrying" && (
            <div class="absolute inset-0 flex flex-col items-center justify-center gap-2 bg-black/60 p-3 text-center text-white">
              {!props.compact && (
                <p class="max-w-xs text-xs text-white/80" title={status().error}>
                  {t("dashboards.widget.camera.retrying", { n: status().retryIn ?? 0 })}
                </p>
              )}
              <Button size="sm" variant="secondary" onPress={() => player?.reconnect()}>
                <Icon icon={RefreshCw} size={14} />
                {t("dashboards.widget.camera.reconnect")}
              </Button>
            </div>
          )}
          {isVideo() && status().phase === "playing" && (
            <div class="absolute end-2 top-2">
              <Tip label={muted() ? t("dashboards.widget.media.unmute") : t("dashboards.widget.media.mute")}>
                <Button
                  isIconOnly
                  size="sm"
                  variant="ghost"
                  class="bg-black/45 text-white hover:bg-black/65"
                  aria-label={muted() ? t("dashboards.widget.media.unmute") : t("dashboards.widget.media.mute")}
                  onPress={() => {
                    muted.update((m) => !m);
                    player?.setMuted(muted());
                  }}
                >
                  <Icon icon={muted() ? VolumeX : Volume2} size={16} />
                </Button>
              </Tip>
            </div>
          )}
          {props.showPtz && hasPtz(st()) && <PtzControls entityId={props.entityId} compact={props.compact} />}
        </>
      )}
    </>
  );
}

function PtzButton(props: { label: string; icon: IconData; move: PtzMove; onStart: (m: PtzMove) => void; onStop: () => void }) {
  return (
    <Tip label={props.label}>
      <Button
        isIconOnly
        size="sm"
        variant="ghost"
        class="text-white hover:bg-white/20"
        aria-label={props.label}
        onPressStart={() => props.onStart(props.move)}
        onPressEnd={() => props.onStop()}
      >
        <Icon icon={props.icon} size={16} />
      </Button>
    </Tip>
  );
}

type PtzMove = { pan?: "LEFT" | "RIGHT"; tilt?: "UP" | "DOWN"; zoom?: "ZOOM_IN" | "ZOOM_OUT" };

/** Arrow pad + zoom (press and hold = ContinuousMove, release = Stop) and a preset picker. Overlays the video. */
function PtzControls(props: { entityId: string; compact?: boolean }) {
  const st = entity(props.entityId);
  const presets = computed(() => ptzPresets(st()));
  const preset = signal("");
  let moving = false;
  const ptz = (data: Record<string, unknown>) => void callService("onvif", "ptz", { entity_id: props.entityId, ...data });
  const start = (move: PtzMove) => {
    moving = true;
    // continuous_duration is only a safety cap: the release sends Stop.
    ptz({ move_mode: "ContinuousMove", speed: 0.5, continuous_duration: 30, ...move });
  };
  const stop = () => {
    if (!moving) return;
    moving = false;
    ptz({ move_mode: "Stop" });
  };
  return (
    <>
      {/* PTZ pad: physical directions, not mirrored in right-to-left languages. */}
      <div class="absolute bottom-2 left-2 grid grid-cols-3 grid-rows-3 rounded-2xl bg-black/40 p-0.5 backdrop-blur-sm" data-ptz="pad">
        <span />
        <PtzButton label={t("dashboards.widget.camera.tilt_up")} icon={ChevronUp} move={{ tilt: "UP" }} onStart={start} onStop={stop} />
        <span />
        <PtzButton label={t("dashboards.widget.camera.pan_left")} icon={ChevronLeft} move={{ pan: "LEFT" }} onStart={start} onStop={stop} />
        <span />
        <PtzButton label={t("dashboards.widget.camera.pan_right")} icon={ChevronRight} move={{ pan: "RIGHT" }} onStart={start} onStop={stop} />
        <span />
        <PtzButton label={t("dashboards.widget.camera.tilt_down")} icon={ChevronDown} move={{ tilt: "DOWN" }} onStart={start} onStop={stop} />
        <span />
      </div>
      <div class="absolute bottom-2 right-2 flex flex-col rounded-2xl bg-black/40 p-0.5 backdrop-blur-sm" data-ptz="zoom">
        <PtzButton label={t("dashboards.widget.camera.zoom_in")} icon={ZoomIn} move={{ zoom: "ZOOM_IN" }} onStart={start} onStop={stop} />
        <PtzButton label={t("dashboards.widget.camera.zoom_out")} icon={ZoomOut} move={{ zoom: "ZOOM_OUT" }} onStart={start} onStop={stop} />
      </div>
      {presets().length > 0 && !props.compact && (
        <div class="absolute end-12 top-2 w-36">
          <Pick
            variant={FIELD}
            aria-label={t("dashboards.widget.camera.ptz_preset")}
            class="w-full"
            items={[{ value: "", label: t("dashboards.widget.camera.preset_placeholder") }, ...presets().map((p) => ({ value: p.token, label: p.name }))]}
            value={preset}
            onChange={(v: string) => v && ptz({ move_mode: "GotoPreset", preset: v })}
          />
        </div>
      )}
    </>
  );
}

/** camera.live: live stream with mode badge, mute, reconnect and (optionally) PTZ. Previews show a snapshot. */
export function CameraLiveWidget(props: WidgetProps) {
  const st = entity(props.entityId);
  const ptz = () => props.options.show_ptz !== false && props.size !== "small" && hasPtz(st()) && cameraLive(st());
  return (
    <CameraFrame {...props} widget="camera.live">
      {props.preview ? (
        <CameraSnapshot entityId={props.entityId} interval={3600} />
      ) : (
        <CameraLive entityId={props.entityId} showPtz={ptz()} compact={props.size === "small"} label={ptz() ? entityName(props.entityId, st()) : undefined} />
      )}
      {!ptz() && <CaptionBar entityId={props.entityId} />}
    </CameraFrame>
  );
}
