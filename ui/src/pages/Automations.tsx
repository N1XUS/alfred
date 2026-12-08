// Automations list: enable toggle, run now, last triggered, edit / delete.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { SearchField } from "@rivetjs/ui/search-field";
import { Switch } from "@rivetjs/ui/switch";
import { EllipsisVertical, LayoutTemplate, Play, Plus, Sparkles, Workflow } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { attempt, isAdmin } from "../api/store.ts";
import type { Automation } from "../api/types.ts";
import { Empty, LoadError, Loading, PageHeader, FIELD_CLASS } from "../components/common.tsx";
import { confirm } from "../components/confirm.tsx";
import { SmartAutomations } from "../components/SmartAutomations.tsx";
import { Tip } from "../components/Tip.tsx";
import { relativeTime } from "../lib/format.ts";
import { href, navigate } from "../router.ts";
import { describeTrigger } from "./automationText.ts";

export function Automations(_props: Record<string, never> = {}) {
  const list = signal<Automation[] | null>(null);
  const error = signal("");
  const query = signal("");

  const load = async () => {
    error.set("");
    try {
      list.set(await api.automations());
    } catch (err) {
      error.set(errorMessage(err));
      if (!list()) list.set([]);
    }
  };
  clientEffect(() => {
    void load();
  });

  const filtered = computed(() => {
    const q = query().trim().toLowerCase();
    const all = [...(list() ?? [])].sort((a, b) => a.alias.localeCompare(b.alias));
    return q ? all.filter((a) => a.alias.toLowerCase().includes(q) || (a.description ?? "").toLowerCase().includes(q)) : all;
  });

  const replace = (a: Automation) => list.update((l) => (l ?? []).map((x) => (x.id === a.id ? a : x)));

  return (
    <div>
      <PageHeader
        title="Automations"
        subtitle="Rules that react to triggers, check conditions and run actions."
        actions={
          <>
            {isAdmin() && (
              <Button variant="secondary" onPress={() => navigate("/automations/new?ai=1")}>
                <Icon icon={Sparkles} size={16} />
                Ask AI
              </Button>
            )}
            <Button variant="secondary" onPress={() => navigate("/blueprints")}>
              <Icon icon={LayoutTemplate} size={16} />
              From blueprint
            </Button>
            <Button variant="primary" onPress={() => navigate("/automations/new")}>
              <Icon icon={Plus} size={16} />
              New automation
            </Button>
          </>
        }
      />
      {() =>
        list() === null ? (
          <Loading label="Loading automations…" />
        ) : error() && !list()!.length ? (
          <LoadError message={error()} onRetry={load} />
        ) : !list()!.length ? (
          <Empty
            icon={Workflow}
            title="No automations yet"
            description="Create one from scratch or describe what you want and let the assistant draft it."
            action={
              <Button variant="primary" onPress={() => navigate("/automations/new")}>
                <Icon icon={Plus} size={16} />
                New automation
              </Button>
            }
          />
        ) : (
          <div class="flex flex-col gap-4">
            <SearchField value={query} aria-label="Search automations" class={`${FIELD_CLASS.searchField} max-w-md`}>
              <SearchField.Group>
                <SearchField.SearchIcon />
                <SearchField.Input placeholder="Search automations…" />
                <SearchField.ClearButton />
              </SearchField.Group>
            </SearchField>
            <ul class="flex flex-col divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
              <For each={filtered()} by={(a) => a.id ?? a.alias}>
                {(a) => <AutomationRow automation={a()} onChanged={replace} onDeleted={(id) => list.update((l) => (l ?? []).filter((x) => x.id !== id))} />}
              </For>
            </ul>
            {!filtered().length && <p class="py-6 text-center text-sm text-muted">No automation matches “{query()}”.</p>}
          </div>
        )
      }
      <SmartAutomations onCreated={() => void load()} />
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
    const saved = await attempt(() => api.saveAutomation(id(), { ...prev, enabled }), `Could not ${enabled ? "enable" : "disable"} automation`);
    props.onChanged(saved ?? prev);
    busy.set(false);
  };

  const runNow = async () => {
    running.set(true);
    const ok = await attempt(() => api.triggerAutomation(id()), "Could not run automation", `“${props.automation.alias}” triggered`);
    if (ok)
      props.onChanged({
        ...props.automation,
        last_triggered: new Date().toISOString(),
      });
    running.set(false);
  };

  const remove = async () => {
    const yes = await confirm({
      title: `Delete “${props.automation.alias}”?`,
      body: "The automation and its traces are removed. This cannot be undone.",
      confirmLabel: "Delete",
      danger: true,
    });
    if (!yes) return;
    const ok = await attempt(() => api.deleteAutomation(id()), "Could not delete automation", "Automation deleted");
    if (ok) props.onDeleted(id());
  };

  const triggers = computed(() => props.automation.triggers.map(describeTrigger).join(" · "));

  return (
    <li class="flex items-center gap-3 px-4 py-3 transition-colors hover:bg-surface-secondary/60">
      <Switch
        size="sm"
        aria-label={`Enable ${props.automation.alias}`}
        isSelected={() => props.automation.enabled}
        isDisabled={busy()}
        onChange={(v: boolean) => void setEnabled(v)}
      />
      <a
        href={href(`/automations/edit/${encodeURIComponent(id())}`)}
        class="min-w-0 flex-1 rounded-md outline-none focus-visible:ring-2 focus-visible:ring-focus"
      >
        <div class="flex items-center gap-2">
          <span class={["truncate font-medium", props.automation.enabled ? "text-foreground" : "text-muted"]}>{props.automation.alias}</span>
          {!props.automation.enabled && (
            <Chip size="sm" variant="soft">
              Disabled
            </Chip>
          )}
          <Chip size="sm" variant="soft" class="hidden sm:inline-flex">
            {props.automation.mode}
          </Chip>
          {props.automation.use_blueprint && (
            <Chip size="sm" variant="soft" color="accent" class="hidden sm:inline-flex" title={props.automation.use_blueprint.path}>
              Blueprint
            </Chip>
          )}
        </div>
        <p class="truncate text-xs text-muted">{props.automation.description || triggers() || "No triggers"}</p>
      </a>
      <span class="hidden w-36 shrink-0 text-right text-xs text-muted md:block" title={props.automation.last_triggered ?? ""}>
        {props.automation.last_triggered ? relativeTime(props.automation.last_triggered) : "Never triggered"}
      </span>
      <Button size="sm" variant="secondary" isPending={running()} onPress={runNow} aria-label={`Run ${props.automation.alias} now`}>
        <Icon icon={Play} size={14} />
        <span class="hidden sm:inline">Run</span>
      </Button>
      <Dropdown>
        <Tip label="More actions">
          <Button size="sm" variant="ghost" isIconOnly aria-label={`More actions for ${props.automation.alias}`}>
            <Icon icon={EllipsisVertical} size={16} />
          </Button>
        </Tip>
        <Dropdown.Menu
          aria-label="Automation actions"
          onAction={(key: string | number) => {
            if (key === "edit") navigate(`/automations/edit/${encodeURIComponent(id())}`);
            else if (key === "traces") navigate(`/automations/edit/${encodeURIComponent(id())}?tab=traces`);
            else if (key === "duplicate") navigate(`/automations/new?copy=${encodeURIComponent(id())}`);
            else if (key === "delete") void remove();
          }}
        >
          <Dropdown.Item id="edit" textValue="Edit">
            Edit
          </Dropdown.Item>
          <Dropdown.Item id="traces" textValue="Traces">
            Traces
          </Dropdown.Item>
          <Dropdown.Item id="duplicate" textValue="Duplicate">
            Duplicate
          </Dropdown.Item>
          <Dropdown.Item id="delete" textValue="Delete" variant="danger">
            Delete
          </Dropdown.Item>
        </Dropdown.Menu>
      </Dropdown>
    </li>
  );
}
