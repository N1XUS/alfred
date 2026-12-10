// i18n: strict
// media_player extras used by MediaControls: position / seek bar (SEEK) and "Browse" (media browser in a bottom sheet
// with this player as the target; BROWSE_MEDIA or PLAY_MEDIA).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Drawer } from "@rivetjs/ui/drawer";
import { Slider } from "@rivetjs/ui/slider";
import { LibraryBig } from "lucide";
import { callService, entityName, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { MediaBrowser } from "../../components/MediaBrowser.tsx";
import { mmss } from "../../lib/format.ts";
import { canBrowseMedia, canPlayMedia, canSeek } from "../caps.ts";
import { ticker } from "../../components/live.tsx";
import { t } from "../../lib/i18n.ts";

const num = (v: unknown): number | undefined => (typeof v === "number" && Number.isFinite(v) ? v : undefined);

/** Position bar from media_position + media_position_updated_at (extrapolated while playing) + media_duration. */
export function MediaProgress(props: { entityId: string }) {
  const st = entity(props.entityId);
  const playing = () => st()?.state === "playing";
  const clock = ticker(1000, playing); // ms; 0 until the browser ticks (same markup on server and client)
  const duration = computed(() => num(st()?.attributes.media_duration) ?? 0);
  const position = computed(() => {
    const a = st()?.attributes;
    let p = num(a?.media_position) ?? 0;
    const at = Date.parse(String(a?.media_position_updated_at ?? ""));
    const ts = clock();
    if (playing() && ts && !Number.isNaN(at)) p += Math.max(0, (ts - at) / 1000);
    return Math.min(duration(), Math.max(0, p));
  });
  const local = signal(0);
  const dragging = signal(false);
  clientEffect(() => {
    const p = position();
    if (!untrack(dragging)) local.set(p);
  });
  const seekable = () => canSeek(st()) && !isUnavailable(st());
  return (
    <>
      {duration() > 0 && (st()?.state === "playing" || st()?.state === "paused" || st()?.state === "buffering") && (
        <div class="flex flex-col gap-0.5">
          <Slider
            class="w-full"
            aria-label={t("dashboards.widget.media.position")}
            minValue={0}
            maxValue={duration()}
            step={1}
            value={local}
            isDisabled={!seekable()}
            onChange={() => dragging.set(true)}
            onChangeEnd={(v: number | number[]) => {
              dragging.set(false);
              const pos = Array.isArray(v) ? v[0] : v;
              void callService("media_player", "media_seek", { entity_id: props.entityId, seek_position: Math.round(pos) });
            }}
          >
            <Slider.Track>
              <Slider.Fill />
              {seekable() && <Slider.Thumb />}
            </Slider.Track>
          </Slider>
          <div dir="ltr" class="flex justify-between text-xs tabular-nums text-muted">
            <span>{mmss(local())}</span>
            <span>-{mmss(duration() - local())}</span>
          </div>
        </div>
      )}
    </>
  );
}

/** "Browse" chip → compact bottom sheet with the media browser (this player as the target). Grouping and the rest go
 * through the assistant / services (media_player.join / unjoin). */
export function MediaExtras(props: { entityId: string; large?: boolean }) {
  const st = entity(props.entityId);
  const browseOpen = signal(false);
  const browsable = () => canBrowseMedia(st()) || canPlayMedia(st());
  return (
    <>
      {browsable() && (
        <div class="flex items-center gap-2">
          <Button size="sm" variant="secondary" isDisabled={isUnavailable(st())} onPress={() => browseOpen.set(true)}>
            <Icon icon={LibraryBig} size={14} />
            {t("dashboards.widget.media.browse")}
          </Button>
        </div>
      )}
      {browsable() && (
        <Drawer.Content isOpen={browseOpen} placement="bottom" class="max-h-[70vh]">
          <Drawer.Header>
            <Drawer.Heading>{entityName(props.entityId)}</Drawer.Heading>
          </Drawer.Header>
          <Drawer.Body class="flex min-h-[40vh] flex-col">{browseOpen() && <MediaBrowser target={props.entityId} class="flex-1" />}</Drawer.Body>
        </Drawer.Content>
      )}
    </>
  );
}
