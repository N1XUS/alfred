// Plugin store: browse plugins from the bundled examples and the configured registry URLs,
// install / update them, and manage the registry list (admin).
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { SearchField } from "@rivetjs/ui/search-field";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowLeft, Check, Download, ExternalLink, Info, Library, PackageSearch, Plus, RefreshCw, Trash2 } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, isAdmin, isOwner } from "../api/store.ts";
import type { Plugin, PluginRegistryResponse, RegistryPlugin } from "../api/types.ts";
import { Empty, LoadError, Loading, FIELD_CLASS, FIELD, FormDialog } from "../components/common.tsx";
import { Tip } from "../components/Tip.tsx";
import { t } from "../lib/i18n.ts";
import { webUrl } from "../lib/links.ts";

const BUNDLED = "bundled";

function RegistryHint() {
  return (
    <p class="text-sm text-muted">{t("devices.store.registry_hint", { url: "https://example.org/alfred-registry.json" })}</p>
  );
}

export function PluginStore(props: { onBack: () => void; onInstalled: (p: Plugin) => void }) {
  const data = signal<PluginRegistryResponse | null>(null);
  const error = signal("");
  const refreshing = signal(false);
  const query = signal("");
  const tag = signal<string | null>(null);
  const busy = signal<string | null>(null);
  const regsOpen = signal(false);

  const load = async (refresh = false) => {
    error.set("");
    refreshing.set(refresh);
    try {
      data.set(await api.pluginRegistry(refresh));
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      refreshing.set(false);
    }
  };
  clientEffect(() => {
    void load();
  });

  const tags = computed(() => [...new Set((data()?.plugins ?? []).flatMap((p) => p.tags ?? []))].sort());
  const filtered = computed(() => {
    const q = query().trim().toLowerCase();
    const tg = tag();
    return (data()?.plugins ?? [])
      .filter((p) => !tg || (p.tags ?? []).includes(tg))
      .filter((p) => !q || [p.name, p.id, p.description, p.author ?? "", ...(p.tags ?? [])].some((s) => s.toLowerCase().includes(q)))
      .sort(
        (a, b) =>
          Number(b.update_available) - Number(a.update_available) ||
          Number(a.registry === BUNDLED) - Number(b.registry === BUNDLED) ||
          a.name.localeCompare(b.name),
      );
  });

  const install = async (p: RegistryPlugin) => {
    busy.set(`${p.registry}|${p.id}`);
    await attempt(async () => {
      const res = await api.installFromRegistry(p.id, p.registry);
      toast.success(t(p.update_available ? "devices.store.updated" : "devices.store.installed", { name: res.name, version: res.version }));
      props.onInstalled(res);
      await load();
    }, t("devices.store.install_failed", { name: p.name }));
    busy.set(null);
  };

  return (
    <div class="flex flex-col gap-4">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <Button variant="ghost" size="sm" onPress={() => props.onBack()}>
          <Icon icon={ArrowLeft} size={14} class="rtl:-scale-x-100" />
          {t("devices.store.installed_plugins")}
        </Button>
        <div class="flex gap-2">
          {isAdmin() && (
            <Button variant="ghost" size="sm" isPending={refreshing()} onPress={() => void load(true)}>
              <Icon icon={RefreshCw} size={14} />
              {t("devices.store.refresh")}
            </Button>
          )}
          {isOwner() && (
            <Button variant="secondary" size="sm" onPress={() => regsOpen.set(true)}>
              <Icon icon={Library} size={14} />
              {t("devices.store.registries")}
            </Button>
          )}
        </div>
      </div>
      {isAdmin() && !isOwner() && <p class="text-xs text-muted">{t("devices.store.owner_only")}</p>}

      <div class="flex flex-col gap-3">
        <SearchField value={query} aria-label={t("devices.store.search")} class={`${FIELD_CLASS.searchField} max-w-md`}>
          <SearchField.Group>
            <SearchField.SearchIcon />
            <SearchField.Input placeholder={t("devices.store.search_placeholder")} />
            <SearchField.ClearButton />
          </SearchField.Group>
        </SearchField>
        {() =>
          tags().length ? (
            <div class="flex flex-wrap gap-1.5" role="group" aria-label={t("devices.store.filter_tag")}>
              <Button size="sm" variant={tag() === null ? "primary" : "secondary"} class="h-7 rounded-full px-3 text-xs" onPress={() => tag.set(null)}>
                {t("devices.store.all")}
              </Button>
              {tags().map((tg) => (
                <Button
                  size="sm"
                  variant={tag() === tg ? "primary" : "secondary"}
                  class="h-7 rounded-full px-3 text-xs"
                  onPress={() => tag.set(tag() === tg ? null : tg)}
                >
                  {tg}
                </Button>
              ))}
            </div>
          ) : null
        }
      </div>

      {() =>
        data()?.errors?.length ? (
          <Alert status="warning">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Title>{t("devices.store.registries_failed")}</Alert.Title>
              <Alert.Description>
                <ul class="flex flex-col gap-0.5">
                  {data()!.errors.map((e) => (
                    <li>
                      <span class="font-mono text-xs">{e.registry}</span>: {e.error}
                    </li>
                  ))}
                </ul>
              </Alert.Description>
            </Alert.Content>
          </Alert>
        ) : null
      }

      {() =>
        data() === null && !error() ? (
          <Loading label={t("devices.store.loading")} />
        ) : error() && !data() ? (
          <LoadError message={t("devices.store.load_failed", { error: error() })} onRetry={() => void load()} />
        ) : !filtered().length ? (
          <div class="flex flex-col gap-3">
            <Empty icon={PackageSearch} title={t("devices.store.no_match")} description={query() || tag() ? t("devices.store.no_match_hint") : t("devices.store.none")} />
            <div class="flex items-start gap-2 rounded-xl bg-surface-secondary p-3">
              <Icon icon={Info} size={16} class="mt-0.5 shrink-0 text-muted" />
              <RegistryHint />
            </div>
          </div>
        ) : (
          <div class="flex flex-col gap-3">
            <div class="grid gap-3 lg:grid-cols-2 2xl:grid-cols-3">
              <For each={filtered()} by={(p) => `${p.registry}|${p.id}`}>
                {(p) => (
                  <StoreCard
                    plugin={p()}
                    busy={busy() === `${p().registry}|${p().id}`}
                    disabled={busy() !== null}
                    onInstall={() => void install(p())}
                    onTag={(tg) => tag.set(tg)}
                  />
                )}
              </For>
            </div>
            {() =>
              !(data()?.registries ?? []).length ? (
                <div class="flex items-start gap-2 rounded-xl bg-surface-secondary p-3">
                  <Icon icon={Info} size={16} class="mt-0.5 shrink-0 text-muted" />
                  <RegistryHint />
                </div>
              ) : null
            }
          </div>
        )
      }

      {() => (regsOpen() ? <RegistriesModal open={regsOpen} registries={data()?.registries ?? []} onSaved={() => void load(true)} /> : null)}
    </div>
  );
}

function StoreCard(props: { plugin: RegistryPlugin; busy: boolean; disabled: boolean; onInstall: () => void; onTag: (tag: string) => void }) {
  const p = () => props.plugin;
  const link = () => webUrl(p().homepage) ?? webUrl(p().repo);
  return (
    <article class="flex min-w-0 flex-col gap-3 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <header class="flex items-start justify-between gap-3">
        <div class="min-w-0">
          <h3 class="truncate font-semibold">{p().name}</h3>
          <p class="truncate text-xs text-muted">
            <span class="font-mono">{p().id}</span> · {t("devices.store.version", { version: p().version })}
            {p().author ? ` · ${p().author}` : ""}
          </p>
        </div>
        {p().registry === BUNDLED ? (
          <Chip size="sm" variant="soft" class="shrink-0">
            {t("devices.store.bundled")}
          </Chip>
        ) : null}
      </header>
      <p class="line-clamp-3 text-sm text-muted">{p().description}</p>
      <div class="flex flex-wrap gap-1">
        {(p().tags ?? []).map((tg) => (
          <button
            type="button"
            class="rounded-full bg-surface-secondary px-2 py-0.5 text-[11px] text-muted hover:text-foreground"
            onClick={() => props.onTag(tg)}
          >
            #{tg}
          </button>
        ))}
        {p().arch?.length ? <span class="px-1 text-[11px] text-muted">{p().arch!.join(" · ")}</span> : null}
      </div>
      <footer class="mt-auto flex flex-wrap items-center justify-between gap-2">
        <span class="min-w-0 truncate text-[11px] text-muted" title={p().registry}>
          {p().registry === BUNDLED ? t("devices.store.shipped") : p().registry}
        </span>
        <div class="flex items-center gap-1.5">
          {link() && (
            <a
              href={link()!}
              target="_blank"
              rel="noopener noreferrer"
              class="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-accent hover:bg-surface-secondary"
              aria-label={t("devices.store.website_of", { name: p().name })}
            >
              <Icon icon={ExternalLink} size={12} />
              {t("devices.store.website")}
            </a>
          )}
          {p().installed && !p().update_available ? (
            <Chip size="sm" variant="soft" color="success">
              <Icon icon={Check} size={12} />
              {p().installed_version ? t("devices.store.installed_v", { version: p().installed_version }) : t("devices.store.installed_chip")}
            </Chip>
          ) : (
            <Button
              size="sm"
              variant={p().update_available ? "secondary" : "primary"}
              isPending={props.busy}
              isDisabled={!isOwner() || props.disabled}
              onPress={() => props.onInstall()}
            >
              <Icon icon={p().update_available ? RefreshCw : Download} size={14} />
              {p().update_available ? t("devices.store.update_to", { version: p().version }) : t("devices.store.install")}
            </Button>
          )}
        </div>
      </footer>
      {p().update_available && p().installed_version && <p class="-mt-1 text-[11px] text-muted">{t("devices.store.installed_was", { version: p().installed_version })}</p>}
    </article>
  );
}

function RegistriesModal(props: { open: ReturnType<typeof signal<boolean>>; registries: string[]; onSaved: () => void }) {
  const list = signal<string[]>([...props.registries]);
  const adding = signal("");
  const saving = signal(false);
  const addError = signal("");

  const add = () => {
    const url = adding().trim();
    if (!url) return;
    if (!/^https?:\/\/\S+$/i.test(url)) {
      addError.set(t("devices.store.url_invalid"));
      return;
    }
    if (list().includes(url)) {
      addError.set(t("devices.store.url_duplicate"));
      return;
    }
    list.set([...list(), url]);
    adding.set("");
    addError.set("");
  };

  const save = async () => {
    if (adding().trim()) add();
    if (addError()) return;
    await attempt(
      async () => {
        await api.savePluginRegistries(list());
        toast.success(t("devices.store.registries_saved"));
        props.open.set(false);
        props.onSaved();
      },
      t("devices.store.registries_save_failed"),
      undefined,
      saving,
    );
  };

  return (
    <FormDialog open={props.open} title={t("devices.store.registries_title")} size="md" pending={saving()} onSave={save}>
      <div class="flex flex-col gap-4">
        <p class="text-sm text-muted">{t("devices.store.registries_hint")}</p>
        {() =>
          list().length ? (
            <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
              {list().map((url) => (
                <li class="flex items-center gap-2 px-3 py-2">
                  <span class="min-w-0 flex-1 truncate font-mono text-xs" title={url}>
                    {url}
                  </span>
                  <Tip label={t("common.action.remove")}>
                    <Button size="sm" variant="ghost" isIconOnly aria-label={t("devices.store.remove_url", { url })} onPress={() => list.set(list().filter((x) => x !== url))}>
                      <Icon icon={Trash2} size={14} />
                    </Button>
                  </Tip>
                </li>
              ))}
            </ul>
          ) : (
            <p class="rounded-xl bg-surface-secondary px-3 py-4 text-center text-sm text-muted">{t("devices.store.no_registries")}</p>
          )
        }
        <form
          class="flex items-end gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            add();
          }}
        >
          <TextField
            variant={FIELD}
            class="flex-1"
            label={t("devices.store.registry_url")}
            value={adding}
            placeholder="https://example.org/alfred-registry.json"
            inputMode="url"
            isInvalid={!!addError()}
            errorMessage={addError()}
            onChange={() => addError.set("")}
          />
          <Button type="submit" variant="secondary">
            <Icon icon={Plus} size={14} />
            {t("common.action.add")}
          </Button>
        </form>
      </div>
    </FormDialog>
  );
}
