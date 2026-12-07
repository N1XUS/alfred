// Plugin store: browse plugins from the bundled examples and the configured registry URLs,
// install / update them, and manage the registry list (admin).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Modal } from "@rivetjs/ui/modal";
import { SearchField } from "@rivetjs/ui/search-field";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowLeft, Check, Download, ExternalLink, Info, Library, PackageSearch, Plus, RefreshCw, Trash2 } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { isAdmin } from "../api/store.ts";
import type { Plugin, PluginRegistryResponse, RegistryPlugin } from "../api/types.ts";
import { Empty, LoadError, Loading, FIELD_CLASS, FIELD } from "../components/common.tsx";
import { Tip } from "../components/Tip.tsx";

const BUNDLED = "bundled";

function RegistryHint() {
  return (
    <p class="text-sm text-muted">
      More plugins appear when you add a registry: a URL to a JSON index published by a plugin author or community (for example{" "}
      <span class="font-mono">https://example.org/alfred-registry.json</span>). Use <strong class="font-medium text-foreground">Registries</strong> to add one.
    </p>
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
    const t = tag();
    return (data()?.plugins ?? [])
      .filter((p) => !t || (p.tags ?? []).includes(t))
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
    try {
      const res = await api.installFromRegistry(p.id, p.registry);
      toast.success(`${p.update_available ? "Updated" : "Installed"} ${res.name} ${res.version}`);
      props.onInstalled(res);
      await load();
    } catch (err) {
      toast.danger(`Could not install ${p.name}`, {
        description: errorMessage(err),
      });
    } finally {
      busy.set(null);
    }
  };

  return (
    <div class="flex flex-col gap-4">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <Button variant="ghost" size="sm" onPress={() => props.onBack()}>
          <Icon icon={ArrowLeft} size={14} />
          Installed plugins
        </Button>
        <div class="flex gap-2">
          {isAdmin() && (
            <Button variant="ghost" size="sm" isPending={refreshing()} onPress={() => void load(true)}>
              <Icon icon={RefreshCw} size={14} />
              Refresh
            </Button>
          )}
          {isAdmin() && (
            <Button variant="secondary" size="sm" onPress={() => regsOpen.set(true)}>
              <Icon icon={Library} size={14} />
              Registries
            </Button>
          )}
        </div>
      </div>

      <div class="flex flex-col gap-3">
        <SearchField value={query} aria-label="Search plugins" class={`${FIELD_CLASS.searchField} max-w-md`}>
          <SearchField.Group>
            <SearchField.SearchIcon />
            <SearchField.Input placeholder="Search plugins…" />
            <SearchField.ClearButton />
          </SearchField.Group>
        </SearchField>
        {() =>
          tags().length ? (
            <div class="flex flex-wrap gap-1.5" role="group" aria-label="Filter by tag">
              <Button size="sm" variant={tag() === null ? "primary" : "secondary"} class="h-7 rounded-full px-3 text-xs" onPress={() => tag.set(null)}>
                All
              </Button>
              {tags().map((t) => (
                <Button
                  size="sm"
                  variant={tag() === t ? "primary" : "secondary"}
                  class="h-7 rounded-full px-3 text-xs"
                  onPress={() => tag.set(tag() === t ? null : t)}
                >
                  {t}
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
              <Alert.Title>Some registries could not be loaded</Alert.Title>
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
          <Loading label="Loading plugin registries…" />
        ) : error() && !data() ? (
          <LoadError message={`Could not load the plugin store: ${error()}`} onRetry={() => void load()} />
        ) : !filtered().length ? (
          <div class="flex flex-col gap-3">
            <Empty icon={PackageSearch} title="No plugins match" description={query() || tag() ? "Try another search or tag." : "No plugins are available."} />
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
                    onTag={(t) => tag.set(t)}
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

function StoreCard(props: { plugin: RegistryPlugin; busy: boolean; disabled: boolean; onInstall: () => void; onTag: (t: string) => void }) {
  const p = () => props.plugin;
  const link = () => p().homepage || p().repo || null;
  return (
    <article class="flex min-w-0 flex-col gap-3 rounded-2xl border border-separator bg-surface p-4 shadow-xs">
      <header class="flex items-start justify-between gap-3">
        <div class="min-w-0">
          <h3 class="truncate font-semibold">{p().name}</h3>
          <p class="truncate text-xs text-muted">
            <span class="font-mono">{p().id}</span> · v{p().version}
            {p().author ? ` · ${p().author}` : ""}
          </p>
        </div>
        {p().registry === BUNDLED ? (
          <Chip size="sm" variant="soft" class="shrink-0">
            Bundled
          </Chip>
        ) : null}
      </header>
      <p class="line-clamp-3 text-sm text-muted">{p().description}</p>
      <div class="flex flex-wrap gap-1">
        {(p().tags ?? []).map((t) => (
          <button
            type="button"
            class="rounded-full bg-surface-secondary px-2 py-0.5 text-[11px] text-muted hover:text-foreground"
            onClick={() => props.onTag(t)}
          >
            #{t}
          </button>
        ))}
        {p().arch?.length ? <span class="px-1 text-[11px] text-muted">{p().arch!.join(" · ")}</span> : null}
      </div>
      <footer class="mt-auto flex flex-wrap items-center justify-between gap-2">
        <span class="min-w-0 truncate text-[11px] text-muted" title={p().registry}>
          {p().registry === BUNDLED ? "Shipped with Alfred" : p().registry}
        </span>
        <div class="flex items-center gap-1.5">
          {link() && (
            <a
              href={link()!}
              target="_blank"
              rel="noopener noreferrer"
              class="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-accent hover:bg-surface-secondary"
              aria-label={`Website of ${p().name}`}
            >
              <Icon icon={ExternalLink} size={12} />
              Website
            </a>
          )}
          {p().installed && !p().update_available ? (
            <Chip size="sm" variant="soft" color="success">
              <Icon icon={Check} size={12} />
              {`Installed${p().installed_version ? ` v${p().installed_version}` : ""}`}
            </Chip>
          ) : (
            <Button
              size="sm"
              variant={p().update_available ? "secondary" : "primary"}
              isPending={props.busy}
              isDisabled={!isAdmin() || props.disabled}
              onPress={() => props.onInstall()}
            >
              <Icon icon={p().update_available ? RefreshCw : Download} size={14} />
              {p().update_available ? `Update to v${p().version}` : "Install"}
            </Button>
          )}
        </div>
      </footer>
      {p().update_available && p().installed_version && <p class="-mt-1 text-[11px] text-muted">Installed: v{p().installed_version}</p>}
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
      addError.set("Enter an http(s) URL.");
      return;
    }
    if (list().includes(url)) {
      addError.set("This registry is already in the list.");
      return;
    }
    list.set([...list(), url]);
    adding.set("");
    addError.set("");
  };

  const save = async () => {
    if (adding().trim()) add();
    if (addError()) return;
    saving.set(true);
    try {
      await api.savePluginRegistries(list());
      toast.success("Registries saved");
      props.open.set(false);
      props.onSaved();
    } catch (err) {
      toast.danger("Could not save registries", {
        description: errorMessage(err),
      });
    } finally {
      saving.set(false);
    }
  };

  return (
    <Modal.Content isOpen={props.open} size="md">
      <Modal.Header>
        <Modal.Heading>Plugin registries</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        <div class="flex flex-col gap-4">
          <p class="text-sm text-muted">
            A registry is a JSON index of plugins hosted at a URL. The bundled example plugins are always available and are not listed here.
          </p>
          {() =>
            list().length ? (
              <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
                {list().map((url) => (
                  <li class="flex items-center gap-2 px-3 py-2">
                    <span class="min-w-0 flex-1 truncate font-mono text-xs" title={url}>
                      {url}
                    </span>
                    <Tip label="Remove">
                      <Button size="sm" variant="ghost" isIconOnly aria-label={`Remove ${url}`} onPress={() => list.set(list().filter((x) => x !== url))}>
                        <Icon icon={Trash2} size={14} />
                      </Button>
                    </Tip>
                  </li>
                ))}
              </ul>
            ) : (
              <p class="rounded-xl bg-surface-secondary px-3 py-4 text-center text-sm text-muted">No registries yet. Only the bundled examples are shown.</p>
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
              label="Registry URL"
              value={adding}
              placeholder="https://example.org/alfred-registry.json"
              inputMode="url"
              isInvalid={!!addError()}
              errorMessage={addError()}
              onChange={() => addError.set("")}
            />
            <Button type="submit" variant="secondary">
              <Icon icon={Plus} size={14} />
              Add
            </Button>
          </form>
        </div>
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          Cancel
        </Button>
        <Button variant="primary" isPending={saving()} onPress={save}>
          Save
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}
