// i18n: strict
// Live-view sheet content (opened from a camera chip): player with PTZ, on/off, motion detection, snapshot download.
// Frigate events and ONVIF discovery are assistant services (`frigate.get_events`, `onvif.scan`), not UI.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Switch } from "@rivetjs/ui/switch";
import { Download } from "lucide";
import { CAMERA_FEATURE, cameraFeature, cameraLive, downloadSnapshot } from "../../api/camera.ts";
import { attempt, callService } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { CameraLive } from "./CameraView.tsx";
import { t } from "../../lib/i18n.ts";

export function CameraPanel(props: { entityId: string }) {
  const st = entity(props.entityId);
  const saving = signal(false);
  const call = (service: string) => void callService("camera", service, { entity_id: props.entityId });
  const model = () => [st()?.attributes.brand, st()?.attributes.model_name].filter(Boolean).join(" · ");
  const snapshot = async () => {
    await attempt(() => downloadSnapshot(props.entityId), t("dashboards.widget.camera.snapshot_failed"), undefined, saving);
  };
  return (
    <div class="flex flex-col gap-4">
      <div class="relative aspect-video w-full overflow-hidden rounded-xl bg-neutral-950">
        <CameraLive entityId={props.entityId} fit="contain" showPtz />
      </div>
      <div class="flex flex-wrap items-center gap-x-5 gap-y-3">
        {cameraFeature(st(), CAMERA_FEATURE.ON_OFF) && (
          <Switch isSelected={() => st()?.state !== "off"} onChange={(v: boolean) => call(v ? "turn_on" : "turn_off")} label={t("dashboards.widget.camera.camera_on")} />
        )}
        {typeof st()?.attributes.motion_detection === "boolean" && (
          <Switch
            isSelected={() => st()?.attributes.motion_detection === true}
            onChange={(v: boolean) => call(v ? "enable_motion_detection" : "disable_motion_detection")}
            label={t("dashboards.widget.camera.motion_detection")}
          />
        )}
        <Button size="sm" variant="secondary" class="ms-auto" isPending={saving()} isDisabled={!cameraLive(st())} onPress={snapshot}>
          <Icon icon={Download} size={14} />
          {t("dashboards.widget.camera.snapshot")}
        </Button>
      </div>
      {model() && <p class="-mt-2 text-xs text-muted">{model()}</p>}
    </div>
  );
}
