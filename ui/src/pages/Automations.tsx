// i18n: strict
// Automations list: enable toggle, run now, last triggered, edit / delete.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { SearchField } from "@rivetjs/ui/search-field";
import { Switch } from "@rivetjs/ui/switch";
import { EllipsisVertical, LayoutTemplate, Play, Plus, Sparkles, Workflow } from "lucide";
import { api } from "../api/client.ts";
import { attempt, isAdmin } from "../api/store.ts";
import type { Automation } from "../api/types.ts";
import { Empty, Loaded, PageHeader, FIELD_CLASS, useLoad } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { SmartAutomations } from "../components/SmartAutomations.tsx";
import { Tip } from "../components/Tip.tsx";
import { relativeTime } from "../lib/format.ts";
import { t, tOr } from "../lib/i18n.ts";
import { href, navigate } from "../router.ts";
import { describeTrigger } from "./automationText.ts";

export function Automations(_props: Record<string, never> = {}) {
  const loader = useLoad(() => api.automations());
  const list = loader.data;
  const query = signal("");

  const filtered = computed(() => {
    const q = query().trim().toLowerCase();
    const all = [...(list() ?? [])].sort((a, b) => a.alias.localeCompare(b.alias));
    return q ? all.filter((a) => a.alias.toLowerCase().includes(q) || (a.description ?? "").toLowerCase().includes(q)) : all;
  });

  const replace = (a: Automation) => list.update((l) => (l ?? []).map((x) => (x.id === a.id ? a : x)));

  return (
    <div>
      <PageHeader
        title={t("automations.list.title")}
        subtitle={t("automations.list.subtitle")}
        actions={
          <>
            {isAdmin() && (
              <>
                <Button variant="secondary" onPress={() => navigate("/automations/new?ai=1")}>
                  <Icon icon={Sparkles} size={16} />
                  {t("automations.list.ask_ai")}
                </Button>
                <Button variant="secondary" onPress={() => navigate("/blueprints")}>
                  <Icon icon={LayoutTemplate} size={16} />
                  {t("automations.list.from_blueprint")}
                </Button>
                <Button variant="primary" onPress={() => navigate("/automations/new")}>
                  <Icon icon={Plus} size={16} />
                  {t("automations.list.new")}
                </Button>
              </>
            )}
          </>
        }
      />
      <Loaded
        of={loader}
        label={t("automations.list.loading")}
        keepData
        empty={() => (
          <Empty
            icon={Workflow}
            title={t("automations.list.empty_title")}
            description={t("automations.list.empty_hint")}
            action={
              isAdmin() ? (
                <Button variant="primary" onPress={() => navigate("/automations/new")}>
                  <Icon icon={Plus} size={16} />
                  {t("automations.list.new")}
                </Button>
              ) : undefined
            }
          />
        )}
      >
        {() => (
          <div class="flex flex-col gap-4">
            <SearchField value={query} aria-label={t("automations.list.search")} class={`${FIELD_CLASS.searchField} max-w-md`}>
              <SearchField.Group>
                <SearchField.SearchIcon />
                <SearchField.Input placeholder={t("automations.list.search_placeholder")} />
                <SearchField.ClearButton />
              </SearchField.Group>
            </SearchField>
            <ul class="flex flex-col divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
              <For each={filtered()} by={(a) => a.id ?? a.alias}>
                {(a) => <AutomationRow automation={a()} onChanged={replace} onDeleted={(id) => list.update((l) => (l ?? []).filter((x) => x.id !== id))} />}
              </For>
            </ul>
            {!filtered().length && <p class="py-6 text-center text-sm text-muted">{t("automations.list.no_match", { query: query() })}</p>}
          </div>
        )}
      </Loaded>
      <SmartAutomations onCreated={() => void loader.reload()} />
    </div>
  );
}

function AutomationRow(props: { automation: Automation; onChanged: (a: Automation) => void; onDeleted: (id: string) => void }) {
  const busy = signal(false);
  const running = signal(false);
  const id = () => props.automation.id ?? "";

  const setEnabled = async (enabled: boolean) => {
    busy.set(true);
    const prev = props.automation;
    props.onChanged({ ...prev, enabled });
    const saved = await attempt(() => api.saveAutomation(id(), { ...prev, enabled }), enabled ? t("automations.list.enable_failed") : t("automations.list.disable_failed"));
    props.onChanged(saved ?? prev);
    busy.set(false);
  };

  const runNow = async () => {
    running.set(true);
    const ok = await attempt(() => api.triggerAutomation(id()), t("automations.list.run_failed"), t("automations.list.triggered", { name: props.automation.alias }));
    if (ok)
      props.onChanged({
        ...props.automation,
        last_triggered: new Date().toISOString(),
      });
    running.set(false);
  };

  const remove = async () => {
    const yes = await confirm({
      title: t("automations.list.delete_q", { name: props.automation.alias }),
      body: t("automations.list.delete_body"),
    });
    if (!yes) return;
    const ok = await attempt(() => api.deleteAutomation(id()), t("automations.list.delete_failed"), t("automations.list.deleted"));
    if (ok) props.onDeleted(id());
  };

  const triggers = computed(() => props.automation.triggers.map(describeTrigger).join(" · "));

  return (
    <li class="flex items-center gap-3 px-4 py-3 transition-colors hover:bg-surface-secondary/60">
      <Switch
        size="sm"
        aria-label={t("automations.list.enable", { name: props.automation.alias })}
        isSelected={() => props.automation.enabled}
        isDisabled={busy()}
        // Enabling / disabling is a configuration change (admins): members see the state only.
        isReadOnly={!isAdmin()}
        onChange={(v: boolean) => isAdmin() && void setEnabled(v)}
      />
      <a
        href={href(`/automations/edit/${encodeURIComponent(id())}`)}
        class="min-w-0 flex-1 rounded-md outline-none focus-visible:ring-2 focus-visible:ring-focus"
      >
        <div class="flex items-center gap-2">
          <span class={["truncate font-medium", props.automation.enabled ? "text-foreground" : "text-muted"]}>{props.automation.alias}</span>
          {!props.automation.enabled && (
            <Chip size="sm" variant="soft">
              {t("automations.list.disabled")}
            </Chip>
          )}
          <Chip size="sm" variant="soft" class="hidden sm:inline-flex">
            {tOr(`automations.mode.${props.automation.mode}`, props.automation.mode)}
          </Chip>
          {props.automation.use_blueprint && (
            <Chip size="sm" variant="soft" color="accent" class="hidden sm:inline-flex" title={props.automation.use_blueprint.path}>
              {t("automations.list.blueprint")}
            </Chip>
          )}
        </div>
        <p class="truncate text-xs text-muted">{props.automation.description || triggers() || t("automations.list.no_triggers")}</p>
      </a>
      <span class="hidden w-36 shrink-0 text-end text-xs text-muted md:block" title={props.automation.last_triggered ?? ""}>
        {props.automation.last_triggered ? relativeTime(props.automation.last_triggered) : t("automations.list.never_triggered")}
      </span>
      <Button size="sm" variant="secondary" isPending={running()} onPress={runNow} aria-label={t("automations.list.run_now", { name: props.automation.alias })}>
        <Icon icon={Play} size={14} />
        <span class="hidden sm:inline">{t("automations.list.run")}</span>
      </Button>
      <Dropdown>
        <Tip label={t("automations.list.more")}>
          <Button size="sm" variant="ghost" isIconOnly aria-label={t("automations.list.more_for", { name: props.automation.alias })}>
            <Icon icon={EllipsisVertical} size={16} />
          </Button>
        </Tip>
        <Dropdown.Menu
          aria-label={t("automations.list.actions")}
          onAction={(key: string | number) => {
            if (key === "edit") navigate(`/automations/edit/${encodeURIComponent(id())}`);
            else if (key === "traces") navigate(`/automations/edit/${encodeURIComponent(id())}?tab=traces`);
            else if (key === "duplicate") navigate(`/automations/new?copy=${encodeURIComponent(id())}`);
            else if (key === "delete") void remove();
          }}
        >
          <Dropdown.Item id="edit" textValue={t("common.action.edit")}>
            {t("common.action.edit")}
          </Dropdown.Item>
          <Dropdown.Item id="traces" textValue={t("automations.list.traces")}>
            {t("automations.list.traces")}
          </Dropdown.Item>
          {isAdmin() && (
            <Dropdown.Item id="duplicate" textValue={t("automations.list.duplicate")}>
              {t("automations.list.duplicate")}
            </Dropdown.Item>
          )}
          {isAdmin() && (
            <Dropdown.Item id="delete" textValue={t("common.action.delete")} variant="danger">
              {t("common.action.delete")}
            </Dropdown.Item>
          )}
        </Dropdown.Menu>
      </Dropdown>
    </li>
  );
}
