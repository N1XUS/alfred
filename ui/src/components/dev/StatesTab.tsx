// Developer tools › States: every entity state (filter by text, `key=value` attributes, domain) and an editor that
// overwrites Alfred's copy of a state (POST /api/states/{id}, admin only on the hub).
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Input } from "@rivetjs/ui/input";
import { Label } from "@rivetjs/ui/label";
import { SearchField } from "@rivetjs/ui/search-field";
import { toast } from "@rivetjs/ui/toast";
import { ExternalLink, RotateCcw, Save, Shapes } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { allStates, applyStates, entity, entityIds } from "../../api/ws.ts";
import { attributesLine, filterStates, STATE_ROWS, stateDomains } from "../../lib/devStates.ts";
import { formatData, parseData } from "../../lib/devYaml.ts";
import { relativeTime } from "../../lib/format.ts";
import { Empty, FIELD, FIELD_CLASS, Panel } from "../common.tsx";
import { openEntity } from "../entityDialog.ts";
import { Pick } from "../Pick.tsx";
import { SuggestInput } from "../SuggestInput.tsx";
import { CodeResult, DataEditor, dataError, dataFormat, ExplainButton } from "./shared.tsx";

// Kept while the app runs, so switching tabs keeps the filter and the entity being edited.
const query = signal("");
const domain = signal("");
const editId = signal("");

export function StatesTab() {
  const states = computed(() => allStates());
  const rows = computed(() => filterStates(states(), query(), domain()));
  const shownRows = computed(() => rows().slice(0, STATE_ROWS));
  // Its own computed, so the list below is re-created only when it empties / fills, not on every state change.
  const empty = computed(() => rows().length === 0);
  const domainItems = computed(() => [{ value: "", label: "All domains" }, ...stateDomains(states()).map((d) => ({ value: d, label: d }))]);
  return (
    <div class="grid gap-5 xl:grid-cols-[minmax(0,1fr)_minmax(0,28rem)]">
      <div class="min-w-0">
        <div class="mb-3 flex flex-wrap items-center gap-2">
          <SearchField class={`${FIELD_CLASS.searchField} min-w-[14rem] flex-1`} value={query} aria-label="Filter states">
            <SearchField.Group>
              <SearchField.SearchIcon />
              <SearchField.Input placeholder="Filter: kitchen, state=on, device_class=temperature…" />
              <SearchField.ClearButton />
            </SearchField.Group>
          </SearchField>
          <div class="w-44">
            <Pick variant={FIELD} aria-label="Domain" items={domainItems()} value={domain} />
          </div>
        </div>
        <p class="mb-2 text-xs text-muted">
          {rows().length > STATE_ROWS ? `Showing ${STATE_ROWS} of ${rows().length} — narrow the filter to see the rest.` : `${rows().length} of ${states().length} entities`}
        </p>
        {() =>
          empty() ? (
            <Empty icon={Shapes} title="No matching entities" description="Try another filter, or type a new entity id in the editor to create a state." />
          ) : (
            <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface">
              <For each={shownRows()} by={(s) => s.entity_id}>
                {(st) => (
                  <li>
                    <button
                      type="button"
                      class={[
                        "flex w-full flex-col gap-0.5 px-4 py-2.5 text-left outline-none transition-colors hover:bg-surface-secondary focus-visible:bg-surface-secondary",
                        editId() === st().entity_id && "bg-accent-soft",
                      ]}
                      aria-current={editId() === st().entity_id ? "true" : undefined}
                      onClick={() => {
                        editId.set(st().entity_id);
                        // Stacked layout: bring the editor (above the list) into view.
                        if (!matchMedia("(min-width: 80rem)").matches) document.getElementById("dev-state-editor")?.scrollIntoView({ behavior: "smooth", block: "start" });
                      }}
                    >
                      <span class="flex min-w-0 items-baseline justify-between gap-3">
                        <span class="truncate font-mono text-[13px] text-foreground">{st().entity_id}</span>
                        <span class="max-w-[45%] shrink-0 truncate text-sm font-medium">{st().state}</span>
                      </span>
                      <span class="truncate text-xs text-muted">{attributesLine(st().attributes) || "No attributes"}</span>
                    </button>
                  </li>
                )}
              </For>
            </ul>
          )
        }
      </div>
      {/* Stacked (narrow screens): the editor comes first, so picking a row shows it without scrolling the list. */}
      <div id="dev-state-editor" class="order-first min-w-0 xl:sticky xl:top-4 xl:order-none xl:self-start">
        <StateEditor />
      </div>
    </div>
  );
}

function StateEditor() {
  const stateText = signal("");
  const attrsText = signal("");
  const pending = signal(false);
  /** The id whose values fill the fields (a known entity), "" for a new one. */
  const loadedFrom = signal("");
  const current = computed(() => (editId() ? entity(editId().trim())() : undefined));

  const fill = () => {
    const st = untrack(current);
    stateText.set(st?.state ?? "");
    attrsText.set(st ? formatData(st.attributes, untrack(dataFormat)) : "");
    loadedFrom.set(st?.entity_id ?? "");
  };
  // Picking another entity (list click or typing a known id) loads its values.
  clientEffect(() => {
    const id = editId().trim();
    const known = !!entity(id)();
    untrack(() => {
      if (known && loadedFrom() !== id) fill();
      else if (!known && loadedFrom()) loadedFrom.set("");
    });
  });
  const changedSince = computed(() => {
    const st = current();
    return !!st && loadedFrom() === st.entity_id && (st.state !== stateText() || formatData(st.attributes, dataFormat()) !== attrsText()) && !pending();
  });
  const validId = computed(() => /^[a-z0-9_]+\.[a-z0-9_]+$/.test(editId().trim()));

  const save = async () => {
    const id = editId().trim();
    let attributes: Record<string, unknown>;
    try {
      attributes = parseData(attrsText());
    } catch (err) {
      toast.danger("Fix the attributes first", { description: errorMessage(err) });
      return;
    }
    pending.set(true);
    try {
      const st = await api.setState(id, { state: stateText(), attributes });
      applyStates([st]);
      loadedFrom.set(id);
      attrsText.set(formatData(st.attributes, dataFormat()));
      toast.success(`Set ${id} to ${st.state}`);
    } catch (err) {
      toast.danger(`Could not set ${id}`, { description: errorMessage(err) });
    } finally {
      pending.set(false);
    }
  };

  return (
    <Panel>
      <div class="flex flex-col gap-4">
        <SuggestInput
          id="dev-state-entity"
          label="Entity"
          value={editId()}
          onChange={(v) => editId.set(v)}
          options={entityIds().map((id) => ({ id }))}
          placeholder="light.kitchen"
          isInvalid={!!editId().trim() && !validId()}
          description={editId().trim() && !validId() ? "Use domain.object_id (lowercase, digits, _)." : !current() && validId() ? "Unknown entity: saving creates it." : undefined}
        />
        <div class="flex flex-col gap-1.5">
          <Label for="dev-state-value" class="text-sm">
            State
          </Label>
          <Input variant={FIELD} id="dev-state-value" class="font-mono text-sm" value={() => stateText()} onInput={(e) => stateText.set(e.currentTarget.value)} />
        </div>
        <DataEditor id="dev-state-attrs" label="Attributes" text={attrsText} class="min-h-[12rem]" placeholder={"friendly_name: Kitchen\nunit_of_measurement: °C"} />
        {current() && (
          <p class="text-xs text-muted">
            Last changed {relativeTime(current()!.last_changed)} · updated {relativeTime(current()!.last_updated)}
          </p>
        )}
        {changedSince() && (
          <Alert status="accent">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>The live state differs from the fields (it changed, or you edited them).</Alert.Description>
            </Alert.Content>
            <Button size="sm" variant="secondary" onPress={fill}>
              <Icon icon={RotateCcw} size={14} />
              Reload
            </Button>
          </Alert>
        )}
        <Alert status="warning">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Title>Temporary</Alert.Title>
            <Alert.Description>This changes only Alfred's copy of the state; nothing is sent to the device. Its integration overwrites it on the next update.</Alert.Description>
          </Alert.Content>
        </Alert>
        <div class="flex flex-wrap items-center justify-end gap-2">
          <ExplainButton kind="state" isDisabled={!current()} subject={() => editId().trim()} payload={() => current() ?? null} />
          <Button size="sm" variant="secondary" isDisabled={!current()} onPress={() => openEntity(editId().trim())}>
            <Icon icon={ExternalLink} size={14} />
            Open entity
          </Button>
          <Button size="sm" isPending={pending()} isDisabled={!validId() || !!dataError(attrsText())} onPress={() => void save()}>
            <Icon icon={Save} size={14} />
            Set state
          </Button>
        </div>
        {current() && <CodeResult label="Current state as JSON" code={JSON.stringify(current(), null, 2)} />}
      </div>
    </Panel>
  );
}
