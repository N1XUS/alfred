// Entity id input(s) for schema forms: an autocomplete over the live entity ids, optionally limited to domains.
// Single: one input. Multiple: an ordered list of chosen entities plus an "add" input.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Plus, X } from "lucide";
import { domainOf, entityName } from "../api/store.ts";
import { entityIds } from "../api/ws.ts";
import { SuggestInput } from "./SuggestInput.tsx";
import { Tip } from "./Tip.tsx";

/** `["a.b", …]` from a list or a comma separated string. */
export function entityList(v: unknown): string[] {
  if (Array.isArray(v)) return v.map(String).filter(Boolean);
  if (typeof v === "string")
    return v
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
  return [];
}

export function EntityField(props: {
  id: string;
  domains?: string[];
  multiple?: boolean;
  value: () => unknown;
  onChange: (v: string | string[] | undefined) => void;
  invalid?: boolean;
}) {
  const chosen = computed(() => entityList(props.value()));
  const options = computed(() =>
    entityIds()
      .filter((id) => !props.domains?.length || props.domains.includes(domainOf(id)))
      .filter((id) => !props.multiple || !chosen().includes(id))
      .sort(),
  );
  const draft = signal("");
  const suggestions = computed(() => options().map((id) => ({ id, label: entityName(id) })));
  const placeholder = () => (props.domains?.length ? `${props.domains[0]}.…` : "domain.object_id");
  if (!props.multiple) {
    return (
      <SuggestInput
        id={props.id}
        aria-label="Entity"
        options={suggestions()}
        placeholder={placeholder()}
        isInvalid={props.invalid}
        value={String(props.value() ?? "")}
        onChange={(raw) => {
          const v = raw.trim();
          props.onChange(v === "" ? undefined : v);
        }}
      />
    );
  }
  const add = () => {
    const v = draft().trim();
    if (!v || chosen().includes(v)) return;
    props.onChange([...chosen(), v]);
    draft.set("");
  };
  return (
    <div class="flex flex-col gap-2">
      {() =>
        chosen().length ? (
          <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
            {chosen().map((id) => (
              <li class="flex items-center gap-2 px-3 py-1.5">
                <div class="min-w-0 flex-1">
                  <p class="truncate text-sm">{entityName(id)}</p>
                  <p class="truncate font-mono text-[11px] text-muted">{id}</p>
                </div>
                <Tip label="Remove">
                  <Button
                    size="sm"
                    variant="ghost"
                    isIconOnly
                    aria-label={`Remove ${id}`}
                    onPress={() => {
                      const next = chosen().filter((x) => x !== id);
                      props.onChange(next.length ? next : undefined);
                    }}
                  >
                    <Icon icon={X} size={12} />
                  </Button>
                </Tip>
              </li>
            ))}
          </ul>
        ) : null
      }
      <div class="flex gap-2">
        <div class="min-w-0 flex-1" onKeyDown={(e: KeyboardEvent) => e.key === "Enter" && (e.preventDefault(), add())}>
          <SuggestInput
            id={props.id}
            aria-label="Add entity"
            options={suggestions()}
            placeholder={`Add ${placeholder()}`}
            isInvalid={props.invalid}
            value={draft()}
            onChange={(v) => draft.set(v)}
            onPick={() => add()}
          />
        </div>
        <Button size="sm" variant="secondary" onPress={add}>
          <Icon icon={Plus} size={14} />
          Add
        </Button>
      </div>
    </div>
  );
}
