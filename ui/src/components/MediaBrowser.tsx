// i18n: strict
// Media browser: navigates `api/media_source/browse` trees (breadcrumbs = the stack of opened nodes) and plays items
// on a chosen media_player ("Play on…": players with PLAY_MEDIA). The library is either the media sources (no entity:
// local folders, TTS cache, DLNA, Jellyfin / Plex) or the target player's own library (Kodi, Spotify, Sonos favorites…).
// Players with SEARCH_MEDIA (Spotify) get a search box: `media_player.search_media` results open as a node on the stack.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { SearchField } from "@rivetjs/ui/search-field";
import { Pick } from "./Pick.tsx";
import { Spinner } from "@rivetjs/ui/spinner";
import { toast } from "@rivetjs/ui/toast";
import {
  AppWindow,
  ChevronRight,
  Clapperboard,
  Disc3,
  Film,
  Folder,
  FolderOpen,
  Gamepad2,
  Image,
  Layers,
  LayoutGrid,
  Link,
  List,
  ListMusic,
  MicVocal,
  Music,
  Play,
  Podcast,
  RefreshCw,
  Tags,
  Tv,
  User,
  Video,
} from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { mediaApi, mediaUrl, type BrowseMedia } from "../api/media.ts";
import { canBrowseMedia, canPlayMedia, canSearchMedia } from "../widgets/caps.ts";
import { callService, entityName } from "../api/store.ts";
import { entity, entityIds } from "../api/ws.ts";
import type { IconData } from "../lib/icons.ts";
import { t } from "../lib/i18n.ts";
import { Empty, FIELD, FIELD_CLASS, LoadError } from "./common.tsx";
import { Tip } from "./Tip.tsx";

const CLASS_ICON: Record<string, IconData> = {
  album: Disc3,
  app: AppWindow,
  artist: MicVocal,
  channel: Tv,
  composer: User,
  contributing_artist: User,
  directory: Folder,
  episode: Clapperboard,
  game: Gamepad2,
  genre: Tags,
  image: Image,
  movie: Film,
  music: Music,
  playlist: ListMusic,
  podcast: Podcast,
  season: Layers,
  track: Music,
  tv_show: Tv,
  url: Link,
  video: Video,
};
const mediaClassIcon = (cls: string | null | undefined): IconData => CLASS_ICON[String(cls ?? "")] ?? Folder;

/** Children classes shown as a list by default (long, text-first entries). */
const LIST_CLASSES = new Set(["track", "episode", "channel", "podcast", "url"]);

/** Synthetic node holding search results (never sent to the browse API). */
const SEARCH_TYPE = "alfred_search";
const isSearch = (n: BrowseMedia | undefined) => n?.media_content_type === SEARCH_TYPE;

const itemKey = (n: BrowseMedia) => `${n.media_content_type}|${n.media_content_id}|${n.title}`;

type View = "auto" | "grid" | "list";

export function MediaBrowser(props: { target?: string; class?: string }) {
  /** Players that accept play_media (reactive over the entity store). */
  const players = computed(() =>
    entityIds()
      .filter((id) => id.startsWith("media_player."))
      .filter((id) => canPlayMedia(entity(id)()))
      .map((id) => ({ value: id, label: entityName(id) }))
      .sort((a, b) => a.label.localeCompare(b.label)),
  );
  const target = signal(props.target ?? "");
  /** "sources" = media sources (no entity); "player" = the target's own library. */
  const library = signal<string>(props.target && canBrowseMedia(entity(props.target)()) ? "player" : "sources");
  const targetBrowses = computed(() => !!target() && canBrowseMedia(entity(target())()));
  const browseEntity = computed(() => (library() === "player" && targetBrowses() ? target() : ""));
  const searchable = computed(() => !!browseEntity() && canSearchMedia(entity(browseEntity())()));
  const query = signal("");

  const stack = signal<BrowseMedia[]>([]);
  const loading = signal(false);
  const error = signal("");
  const view = signal<View>("auto");
  let seq = 0;

  const current = computed(() => stack()[stack().length - 1]);
  const children = computed(() => current()?.children ?? []);
  const asList = computed(() => (view() === "auto" ? LIST_CLASSES.has(String(current()?.children_media_class ?? "")) : view() === "list"));

  async function open(node: BrowseMedia | null, replace = false) {
    const id = ++seq;
    loading.set(true);
    error.set("");
    try {
      const res = await mediaApi.browse(
        node
          ? { entity_id: browseEntity() || undefined, media_content_id: node.media_content_id, media_content_type: node.media_content_type }
          : { entity_id: browseEntity() || undefined },
      );
      if (id !== seq) return;
      stack.set(replace || !node ? [res] : [...stack(), res]);
    } catch (err) {
      if (id !== seq) return;
      error.set(errorMessage(err));
    } finally {
      if (id === seq) loading.set(false);
    }
  }

  /** `media_player.search_media` on the browsed player; results replace an open search node, else stack on top. */
  async function search(q: string) {
    const text = q.trim();
    const player = browseEntity();
    if (!text || !player) return;
    const id = ++seq;
    loading.set(true);
    error.set("");
    try {
      const res = await api.callService("media_player", "search_media", { entity_id: player, search_query: text });
      if (id !== seq) return;
      const out = (res?.response as Record<string, { result?: BrowseMedia[] }> | null)?.[player]?.result ?? [];
      const node: BrowseMedia = {
        title: t("media.search_results", { query: text }),
        media_class: "directory",
        media_content_id: text,
        media_content_type: SEARCH_TYPE,
        can_play: false,
        can_expand: true,
        children: out,
        not_shown: 0,
      };
      const s = stack();
      stack.set([...(isSearch(s[s.length - 1]) ? s.slice(0, -1) : s), node]);
    } catch (err) {
      if (id !== seq) return;
      error.set(errorMessage(err));
    } finally {
      if (id === seq) loading.set(false);
    }
  }

  function reload() {
    const s = stack();
    if (isSearch(s[s.length - 1])) return void search(s[s.length - 1].media_content_id);
    if (s.length <= 1) return void open(null);
    const top = s[s.length - 1];
    stack.set(s.slice(0, -1));
    void open(top);
  }

  // Root of the chosen library; re-browse when the library (or the browsed player) changes.
  clientEffect(() => {
    browseEntity();
    untrack(() => {
      stack.set([]);
      void open(null);
    });
  });
  // A library of a player that cannot browse falls back to the media sources.
  clientEffect(() => {
    if (!targetBrowses() && untrack(library) === "player") library.set("sources");
  });

  async function play(node: BrowseMedia) {
    const player = target();
    if (!player) {
      toast.warning(t("media.choose_player_first"), { description: t("media.choose_player_hint") });
      return;
    }
    const ok = await callService("media_player", "play_media", {
      entity_id: player,
      media_content_id: node.media_content_id,
      media_content_type: node.media_content_type,
    });
    if (ok) toast.success(t("media.playing", { title: node.title }), { description: t("media.playing_on", { player: entityName(player) }) });
  }

  function activate(node: BrowseMedia) {
    if (node.can_expand) void open(node);
    else if (node.can_play) void play(node);
  }

  const libraryItems = computed(() => [
    { value: "sources", label: t("media.sources") },
    ...(targetBrowses() ? [{ value: "player", label: t("media.player_library", { player: entityName(target()) }) }] : []),
  ]);

  return (
    <div class={["flex min-h-0 flex-col gap-4", props.class]}>
      <div class="flex flex-wrap items-end gap-3">
        <div class="min-w-48 flex-1">
          <Pick
            variant={FIELD}
            label={t("media.play_on")}
            aria-label={t("media.play_on")}
            items={[{ value: "", label: players().length ? t("media.choose_player") : t("media.no_player") }, ...players()]}
            value={target}
          />
        </div>
        <div class="min-w-48 flex-1">
          <Pick variant={FIELD} label={t("media.browse")} aria-label={t("media.browse")} items={libraryItems()} value={library} />
        </div>
        <div class="flex items-center gap-1">
          <Tip label={t("media.grid_view")}>
            <Button
              isIconOnly
              size="sm"
              variant={asList() ? "ghost" : "secondary"}
              aria-label={t("media.grid_view")}
              aria-pressed={asList() ? "false" : "true"}
              onPress={() => view.set("grid")}
            >
              <Icon icon={LayoutGrid} size={16} />
            </Button>
          </Tip>
          <Tip label={t("media.list_view")}>
            <Button
              isIconOnly
              size="sm"
              variant={asList() ? "secondary" : "ghost"}
              aria-label={t("media.list_view")}
              aria-pressed={asList() ? "true" : "false"}
              onPress={() => view.set("list")}
            >
              <Icon icon={List} size={16} />
            </Button>
          </Tip>
          <Tip label={t("media.reload")}>
            <Button isIconOnly size="sm" variant="ghost" aria-label={t("media.reload")} isDisabled={loading()} onPress={reload}>
              <Icon icon={RefreshCw} size={16} />
            </Button>
          </Tip>
        </div>
      </div>

      {searchable() && (
        <SearchField
          class={`${FIELD_CLASS.searchField} w-full`}
          value={query}
          aria-label={t("media.search")}
          onSubmit={(q: string) => void search(q)}
        >
          <SearchField.Group>
            <SearchField.SearchIcon />
            <SearchField.Input placeholder={t("media.search_placeholder")} />
            <SearchField.ClearButton />
          </SearchField.Group>
        </SearchField>
      )}

      <nav aria-label={t("media.path")} class="flex min-h-8 flex-wrap items-center gap-0.5 text-sm">
        <For each={stack} by={(n) => itemKey(n)}>
          {(node, i) => (
            <>
              {i() > 0 && <Icon icon={ChevronRight} size={14} class="text-muted rtl:-scale-x-100" />}
              {i() === stack().length - 1 ? (
                <span class="px-2 font-semibold text-foreground" aria-current="page">
                  {node().title}
                </span>
              ) : (
                <Button
                  size="sm"
                  variant="ghost"
                  onPress={() => {
                    seq++;
                    loading.set(false);
                    error.set("");
                    stack.set(stack().slice(0, i() + 1));
                  }}
                >
                  {node().title}
                </Button>
              )}
            </>
          )}
        </For>
        {loading() && <Spinner size="sm" class="ms-2" />}
      </nav>

      {current()?.can_play && (
        <div class="flex items-center gap-3 rounded-xl bg-surface-secondary p-3">
          <Thumb node={current()!} size="size-12" />
          <p class="min-w-0 flex-1 truncate font-medium">{current()?.title}</p>
          <Button size="sm" variant="primary" isDisabled={!target()} onPress={() => void play(current()!)}>
            <Icon icon={Play} size={14} />
            {t("media.play_all")}
          </Button>
        </div>
      )}

      <div class="min-h-0 flex-1 overflow-auto">
        {error() ? (
          <LoadError message={error()} onRetry={reload} />
        ) : !current() && loading() ? (
          <div class="flex items-center justify-center gap-3 py-16 text-sm text-muted">
            <Spinner size="md" />
            <span>{t("media.loading")}</span>
          </div>
        ) : current() && !children().length && !loading() ? (
          isSearch(current()) ? (
            <Empty icon={FolderOpen} title={t("media.empty_title")} description={t("media.search_empty", { query: current()?.media_content_id ?? "" })} />
          ) : (
            <Empty icon={FolderOpen} title={t("media.empty_title")} description={t("media.empty_hint")} />
          )
        ) : asList() ? (
          <ul class="flex flex-col divide-y divide-separator">
            <For each={children} by={itemKey}>
              {(node) => (
                <li class="flex items-center gap-2 py-1">
                  <Button
                    variant="ghost"
                    class="h-auto w-full min-w-0 flex-1 justify-start gap-3 px-2 py-1.5 text-start"
                    isDisabled={!node().can_expand && !node().can_play}
                    onPress={() => activate(node())}
                  >
                    <Thumb node={node()} size="size-10" />
                    <span class="min-w-0 flex-1 truncate">{node().title}</span>
                    {node().can_expand && <Icon icon={ChevronRight} size={16} class="text-muted rtl:-scale-x-100" />}
                  </Button>
                  {node().can_play && (
                    <Tip label={t("media.play")}>
                      <Button
                        isIconOnly
                        size="sm"
                        variant="secondary"
                        aria-label={t("media.play_item", { title: node().title })}
                        isDisabled={!target()}
                        onPress={() => void play(node())}
                      >
                        <Icon icon={Play} size={14} />
                      </Button>
                    </Tip>
                  )}
                </li>
              )}
            </For>
          </ul>
        ) : (
          <ul class="grid grid-cols-[repeat(auto-fill,minmax(8.5rem,1fr))] gap-3">
            <For each={children} by={itemKey}>
              {(node) => (
                <li class="group relative flex flex-col">
                  <Button
                    variant="ghost"
                    class="flex h-auto w-full flex-col items-stretch justify-start gap-2 p-2 text-start"
                    isDisabled={!node().can_expand && !node().can_play}
                    onPress={() => activate(node())}
                  >
                    <Thumb node={node()} size="aspect-square w-full" iconSize={32} />
                    <span class="line-clamp-2 text-sm font-medium">{node().title}</span>
                  </Button>
                  {node().can_play && (
                    <Tip label={t("media.play")}>
                      <Button
                        isIconOnly
                        size="sm"
                        variant="primary"
                        class="absolute end-3 top-3 rounded-full shadow-md"
                        aria-label={t("media.play_item", { title: node().title })}
                        isDisabled={!target()}
                        onPress={() => void play(node())}
                      >
                        <Icon icon={Play} size={14} />
                      </Button>
                    </Tip>
                  )}
                </li>
              )}
            </For>
          </ul>
        )}
        {(current()?.not_shown ?? 0) > 0 && <p class="mt-3 text-center text-xs text-muted">{t("media.not_shown", { n: current()?.not_shown ?? 0 })}</p>}
        {!target() && players().length > 0 && <p class="mt-3 text-center text-xs text-muted">{t("media.choose_player_to_play")}</p>}
      </div>
    </div>
  );
}

function Thumb(props: { node: BrowseMedia; size: string; iconSize?: number }) {
  const src = () => mediaUrl(props.node.thumbnail);
  return (
    <span class={["flex shrink-0 items-center justify-center overflow-hidden rounded-lg bg-surface-secondary text-muted", props.size]}>
      {src() ? (
        <img src={src()} alt="" loading="lazy" class="size-full object-cover" />
      ) : (
        <Icon
          icon={props.node.can_expand && props.node.media_class === "directory" ? Folder : mediaClassIcon(props.node.media_class)}
          size={props.iconSize ?? 20}
        />
      )}
    </span>
  );
}
