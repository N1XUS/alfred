// i18n: strict
// media_player.full: artwork, title / artist, transport, volume, mute and source (only supported controls).
// TVs (webostv / samsungtv) add: input / app pickers (`input_list`, `app_list`), sound output
// (`sound_mode_list`), the current channel with channel up / down, and volume steps without absolute volume.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Pick } from "../../components/Pick.tsx";
import { ChevronDown, ChevronUp, Minus, Music, Pause, Play, Plus, Power, SkipBack, SkipForward, Volume2, VolumeX } from "lucide";
import { callService, entityName, isUnavailable } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import { VolumeSlider } from "../../components/controls.tsx";
import { formatState } from "../../lib/format.ts";
import { feature, list, MEDIA, mediaSources, mediaSupports } from "../caps.ts";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { FIELD } from "../../components/common.tsx";
import { mediaUrl } from "../../api/media.ts";
import { MediaExtras, MediaProgress } from "./MediaExtras.tsx";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";

function call(entityId: string, service: string, data: Record<string, unknown> = {}) {
  void callService("media_player", service, { entity_id: entityId, ...data });
}

/** `app_list`: [{ id, name }] (TV integrations). */
function appNames(v: unknown): string[] {
  if (!Array.isArray(v)) return [];
  return v
    .map((a) => (a && typeof a === "object" ? String((a as { name?: unknown; id?: unknown }).name ?? (a as { id?: unknown }).id ?? "") : String(a)))
    .filter(Boolean);
}
const prettyOutput = (s: string) => s.replace(/_/g, " ").replace(/\b\w/g, (c) => c.toUpperCase());

export function MediaControls(props: { entityId: string; large?: boolean }) {
  const st = entity(props.entityId);
  const off = () => isUnavailable(st()) || st()?.state === "off";
  const playing = () => st()?.state === "playing";
  const apps = computed(() => (mediaSupports(st(), "select_source", MEDIA.SELECT_SOURCE) ? appNames(st()?.attributes.app_list) : []));
  // TVs list inputs separately from apps; other players keep the plain source list.
  const sources = computed(() => {
    if (!mediaSupports(st(), "select_source", MEDIA.SELECT_SOURCE)) return [];
    const inputs = list(st()?.attributes.input_list);
    return apps().length && inputs.length ? inputs : mediaSources(st());
  });
  const currentApp = () => {
    const src = String(st()?.attributes.source ?? "");
    return apps().includes(src) ? src : "";
  };
  const soundModes = computed(() =>
    feature(st(), "select_sound_mode", MEDIA.SELECT_SOUND_MODE) ? list(st()?.attributes.sound_mode_list) : [],
  );
  const channel = () => st()?.attributes.channel as { number?: string; name?: string } | undefined;
  const stepOnly = () => !mediaSupports(st(), "volume_set", MEDIA.VOLUME_SET) && feature(st(), "volume_step", MEDIA.VOLUME_STEP);
  const muted = () => st()?.attributes.is_volume_muted === true;
  const size = () => (props.large ? "md" : "sm");
  return (
    <div class="flex flex-col gap-3">
      <MediaProgress entityId={props.entityId} />
      <div class="flex items-center justify-center gap-2">
        {mediaSupports(st(), "previous_track", MEDIA.PREVIOUS_TRACK) && (
          <Tip label={t("dashboards.widget.media.previous")}>
            <Button
              isIconOnly
              size={size()}
              variant="ghost"
              aria-label={t("dashboards.widget.media.previous")}
              isDisabled={off()}
              onPress={() => call(props.entityId, "media_previous_track")}
            >
              <Icon icon={SkipBack} size={18} />
            </Button>
          </Tip>
        )}
        {(mediaSupports(st(), "pause", MEDIA.PAUSE) || mediaSupports(st(), "play", MEDIA.PLAY)) && (
          <Tip label={playing() ? t("dashboards.widget.control.pause") : t("dashboards.widget.media.play")}>
            <Button
              isIconOnly
              size="lg"
              variant="primary"
              class="rounded-full"
              aria-label={playing() ? t("dashboards.widget.control.pause") : t("dashboards.widget.media.play")}
              isDisabled={off()}
              onPress={() => call(props.entityId, "media_play_pause")}
            >
              <Icon icon={playing() ? Pause : Play} size={20} />
            </Button>
          </Tip>
        )}
        {mediaSupports(st(), "next_track", MEDIA.NEXT_TRACK) && (
          <Tip label={t("dashboards.widget.media.next")}>
            <Button
              isIconOnly
              size={size()}
              variant="ghost"
              aria-label={t("dashboards.widget.media.next")}
              isDisabled={off()}
              onPress={() => call(props.entityId, "media_next_track")}
            >
              <Icon icon={SkipForward} size={18} />
            </Button>
          </Tip>
        )}
      </div>
      {mediaSupports(st(), "volume_set", MEDIA.VOLUME_SET) && (
        <div class="flex items-center gap-1">
          {mediaSupports(st(), "volume_mute", MEDIA.VOLUME_MUTE) && (
            <Tip label={muted() ? t("dashboards.widget.media.unmute") : t("dashboards.widget.media.mute")}>
              <Button
                isIconOnly
                size="sm"
                variant="ghost"
                aria-label={muted() ? t("dashboards.widget.media.unmute") : t("dashboards.widget.media.mute")}
                aria-pressed={muted() ? "true" : "false"}
                isDisabled={off()}
                onPress={() =>
                  call(props.entityId, "volume_mute", {
                    is_volume_muted: !muted(),
                  })
                }
              >
                <Icon icon={muted() ? VolumeX : Volume2} size={16} />
              </Button>
            </Tip>
          )}
          <div class="flex-1 [&_svg]:hidden">
            <VolumeSlider state={st} />
          </div>
        </div>
      )}
      {stepOnly() && (
        <div class="flex items-center justify-center gap-1">
          {mediaSupports(st(), "volume_mute", MEDIA.VOLUME_MUTE) && (
            <Tip label={muted() ? t("dashboards.widget.media.unmute") : t("dashboards.widget.media.mute")}>
              <Button
                isIconOnly
                size="sm"
                variant="ghost"
                aria-label={muted() ? t("dashboards.widget.media.unmute") : t("dashboards.widget.media.mute")}
                aria-pressed={muted() ? "true" : "false"}
                isDisabled={off()}
                onPress={() => call(props.entityId, "volume_mute", { is_volume_muted: !muted() })}
              >
                <Icon icon={muted() ? VolumeX : Volume2} size={16} />
              </Button>
            </Tip>
          )}
          <Tip label={t("dashboards.widget.media.volume_down")}>
            <Button isIconOnly size="sm" variant="secondary" aria-label={t("dashboards.widget.media.volume_down")} isDisabled={off()} onPress={() => call(props.entityId, "volume_down")}>
              <Icon icon={Minus} size={16} />
            </Button>
          </Tip>
          <span class="px-1 text-xs text-muted">{t("dashboards.widget.media.volume")}</span>
          <Tip label={t("dashboards.widget.media.volume_up")}>
            <Button isIconOnly size="sm" variant="secondary" aria-label={t("dashboards.widget.media.volume_up")} isDisabled={off()} onPress={() => call(props.entityId, "volume_up")}>
              <Icon icon={Plus} size={16} />
            </Button>
          </Tip>
        </div>
      )}
      {channel() && (
        <div class="flex items-center gap-2 rounded-xl bg-surface-secondary px-2 py-1">
          <Tip label={t("dashboards.widget.media.channel_down")}>
            <Button
              isIconOnly
              size="sm"
              variant="ghost"
              aria-label={t("dashboards.widget.media.channel_down")}
              isDisabled={off()}
              onPress={() => call(props.entityId, "media_previous_track")}
            >
              <Icon icon={ChevronDown} size={16} />
            </Button>
          </Tip>
          <p class="min-w-0 flex-1 truncate text-center text-sm">
            <span class="font-semibold tabular-nums">{channel()?.number ?? ""}</span> <span class="text-muted">{channel()?.name ?? ""}</span>
          </p>
          <Tip label={t("dashboards.widget.media.channel_up")}>
            <Button isIconOnly size="sm" variant="ghost" aria-label={t("dashboards.widget.media.channel_up")} isDisabled={off()} onPress={() => call(props.entityId, "media_next_track")}>
              <Icon icon={ChevronUp} size={16} />
            </Button>
          </Tip>
        </div>
      )}
      {sources().length > 0 && (
        <Pick
          variant={FIELD}
          aria-label={apps().length ? t("dashboards.widget.media.input") : t("dashboards.widget.media.source")}
          label={props.large ? (apps().length ? t("dashboards.widget.media.input") : t("dashboards.widget.media.source")) : undefined}
          items={[
            ...(sources().includes(String(st()?.attributes.source ?? "")) || !apps().length ? [] : [{ value: "", label: "—" }]),
            ...sources().map((s) => ({ value: s, label: s })),
          ]}
          value={sources().includes(String(st()?.attributes.source ?? "")) ? String(st()?.attributes.source ?? "") : ""}
          isDisabled={off()}
          onChange={(v: string) => v && v !== st()?.attributes.source && call(props.entityId, "select_source", { source: v })}
        />
      )}
      {apps().length > 0 && (
        <Pick
          variant={FIELD}
          aria-label={t("dashboards.widget.media.app")}
          label={props.large ? t("dashboards.widget.media.app") : undefined}
          items={[{ value: "", label: currentApp() ? "—" : t("dashboards.widget.media.launch_app") }, ...apps().map((a) => ({ value: a, label: a }))]}
          value={currentApp()}
          isDisabled={off()}
          onChange={(v: string) => v && v !== st()?.attributes.source && call(props.entityId, "select_source", { source: v })}
        />
      )}
      {soundModes().length > 0 && (
        <Pick
          variant={FIELD}
          aria-label={t("dashboards.widget.media.sound_output")}
          label={props.large ? t("dashboards.widget.media.sound_output") : undefined}
          items={soundModes().map((m) => ({ value: m, label: prettyOutput(m) }))}
          value={String(st()?.attributes.sound_mode ?? "")}
          isDisabled={off()}
          onChange={(v: string) => v && v !== st()?.attributes.sound_mode && call(props.entityId, "select_sound_mode", { sound_mode: v })}
        />
      )}
      <MediaExtras entityId={props.entityId} large={props.large} />
    </div>
  );
}

export function MediaFull(props: WidgetProps) {
  const st = entity(props.entityId);
  const art = computed(() => (props.options.show_artwork !== false ? mediaUrl(String(st()?.attributes.entity_picture ?? "")) : ""));
  const canPower = () => mediaSupports(st(), "turn_off", MEDIA.TURN_OFF) && mediaSupports(st(), "turn_on", MEDIA.TURN_ON);
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="media_player.full" class="isolate">
      {art() && (
        <div
          aria-hidden="true"
          class="absolute inset-0 -z-10 scale-110 bg-cover bg-center opacity-25 blur-2xl dark:opacity-35"
          style={{ "background-image": `url("${art().replace(/"/g, "%22")}")` }}
        />
      )}
      <div class="flex items-start gap-3">
        <div
          class={[
            "flex shrink-0 items-center justify-center overflow-hidden rounded-xl bg-surface-secondary text-muted shadow-sm",
            props.size === "large" ? "size-24" : "size-14",
          ]}
        >
          {art() ? (
            <img src={art()} alt={t("dashboards.widget.media.artwork_of", { title: String(st()?.attributes.media_title ?? entityName(props.entityId)) })} class="size-full object-cover" />
          ) : (
            <Icon icon={Music} size={24} />
          )}
        </div>
        <div class="min-w-0 flex-1">
          <p class="truncate font-semibold">{String(st()?.attributes.media_title ?? formatState(st()))}</p>
          <p class="truncate text-sm text-muted">{String(st()?.attributes.media_artist ?? st()?.attributes.media_album_name ?? "")}</p>
          <EntityTitle entityId={props.entityId} class="mt-1 [&>span:first-child]:text-xs [&>span:first-child]:text-muted [&>span:last-child]:hidden" />
        </div>
        {canPower() && (
          <Tip label={st()?.state === "off" ? t("dashboards.widget.control.turn_on") : t("dashboards.widget.control.turn_off")}>
            <Button
              isIconOnly
              size="sm"
              variant="ghost"
              aria-label={st()?.state === "off" ? t("dashboards.widget.control.turn_on") : t("dashboards.widget.control.turn_off")}
              isDisabled={isUnavailable(st())}
              onPress={() => call(props.entityId, st()?.state === "off" ? "turn_on" : "turn_off")}
            >
              <Icon icon={Power} size={16} />
            </Button>
          </Tip>
        )}
      </div>
      <div class="mt-auto">
        <MediaControls entityId={props.entityId} large={props.size === "large"} />
      </div>
    </WidgetFrame>
  );
}
