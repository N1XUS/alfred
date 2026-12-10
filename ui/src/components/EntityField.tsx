// i18n: strict
// Entity id input(s): an autocomplete over the live entity ids, optionally limited to domains or a filter.
// Single: one input. Multiple: the chosen entities (a list, optionally reorderable, or chips) plus an "add" input.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { ArrowUp, Plus, X } from "lucide";
import { domainOf, entityName } from "../api/store.ts";
import { entityIds } from "../api/ws.ts";
import { t } from "../lib/i18n.ts";
import { SuggestInput, type Suggestion } from "./SuggestInput.tsx";
import { Tip } from "./Tip.tsx";

/** `["a.b", …]` from a list or a comma separated string. */
function entityList(v: unknown): string[] {
  if (Array.isArray(v)) return v.map(String).filter(Boolean);
  if (typeof v === "string")
    return v
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
  return [];
}

const move = (l: string[], i: number, j: number): string[] => {
  const next = [...l];
  const [x] = next.splice(i, 1);
  next.splice(j, 0, x);
  return next;
};

export function EntityField(props: {
  id?: string;
  domains?: string[];
  /** Extra condition on the suggested entity ids. */
  filter?: (id: string) => boolean;
  /** Suggestions to offer instead of the live entity ids (`domains` / `filter` do not apply). */
  options?: () => Suggestion[];
  multiple?: boolean;
  value: () => unknown;
  /** Multiple: `undefined` when the last entity is removed. */
  onChange: (v: string | string[] | undefined) => void;
  invalid?: boolean;
  /** Multiple: how the chosen entities show. */
  variant?: "list" | "chips";
  /** Multiple, list: move-up buttons. */
  reorder?: boolean;
  /** Multiple: text while nothing is chosen. */
  emptyText?: string;
  /** Multiple: refuse ids that are not known entities (or not among `options`). */
  strict?: boolean;
  placeholder?: string;
}) {
  const chosen = computed(() => entityList(props.value()));
  const suggestions = computed(() =>
    props.options
      ? props.options().filter((o) => !props.multiple || !chosen().includes(o.id))
      : entityIds()
          .filter((id) => !props.domains?.length || props.domains.includes(domainOf(id)))
          .filter((id) => !props.filter || props.filter(id))
          .filter((id) => !props.multiple || !chosen().includes(id))
          .sort()
          .map((id) => ({ id, label: entityName(id) })),
  );
  const draft = signal("");
  const placeholder = () => (props.domains?.length ? `${props.domains[0]}.…` : "domain.object_id");
  if (!props.multiple) {
    return (
      <SuggestInput
        id={props.id}
        aria-label={t("automations.entity.label")}
        options={suggestions()}
        placeholder={props.placeholder ?? placeholder()}
        isInvalid={props.invalid}
        value={String(props.value() ?? "")}
        onChange={(raw) => {
          const v = raw.trim();
          props.onChange(v === "" ? undefined : v);
        }}
      />
    );
  }
  const set = (next: string[]) => props.onChange(next.length ? next : undefined);
  const add = () => {
    const v = draft().trim();
    if (!v || chosen().includes(v)) return;
    if (props.strict && !(props.options ? props.options().some((o) => o.id === v) : entityIds().includes(v))) {
      toast.warning(t("automations.entity.unknown", { id: v }));
      return;
    }
    set([...chosen(), v]);
    draft.set("");
  };
  const remove = (id: string) => set(chosen().filter((x) => x !== id));
  // Chip text: the option's own label when given (e.g. "Every light" for `light.*`), else the entity name.
  const labelOf = (id: string) => props.options?.().find((o) => o.id === id)?.label ?? entityName(id);
  return (
    <div class="flex flex-col gap-2">
      {() =>
        !chosen().length ? (
          props.emptyText ? <p class="text-xs text-muted">{props.emptyText}</p> : null
        ) : props.variant === "chips" ? (
          <ul class="flex flex-wrap gap-1.5">
            {chosen().map((id) => (
              <li class="flex items-center gap-1 rounded-full bg-surface-secondary py-0.5 ps-3 pe-1 text-xs">
                <span class="max-w-[16rem] truncate">{labelOf(id)}</span>
                <Tip label={t("common.action.remove")}>
                  <Button size="sm" variant="ghost" isIconOnly class="size-6 min-w-0" aria-label={t("automations.entity.remove", { name: labelOf(id) })} onPress={() => remove(id)}>
                    <Icon icon={X} size={12} />
                  </Button>
                </Tip>
              </li>
            ))}
          </ul>
        ) : (
          <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
            {chosen().map((id, i) => (
              <li class="flex items-center gap-2 px-3 py-1.5">
                <div class="min-w-0 flex-1">
                  <p class="truncate text-sm">{entityName(id)}</p>
                  <p class="truncate font-mono text-[11px] text-muted">{id}</p>
                </div>
                {props.reorder && (
                  <Tip label={t("automations.entity.move_up")}>
                    <Button size="sm" variant="ghost" isIconOnly aria-label={t("automations.entity.move_id_up", { id })} isDisabled={i === 0} onPress={() => set(move(chosen(), i, i - 1))}>
                      <Icon icon={ArrowUp} size={12} />
                    </Button>
                  </Tip>
                )}
                <Tip label={t("common.action.remove")}>
                  <Button size="sm" variant="ghost" isIconOnly aria-label={t("automations.entity.remove", { name: id })} onPress={() => remove(id)}>
                    <Icon icon={X} size={12} />
                  </Button>
                </Tip>
              </li>
            ))}
          </ul>
        )
      }
      <div class="flex gap-2">
        <div class="min-w-0 flex-1" onKeyDown={(e: KeyboardEvent) => e.key === "Enter" && (e.preventDefault(), add())}>
          <SuggestInput
            id={props.id}
            aria-label={t("automations.entity.add")}
            options={suggestions()}
            placeholder={props.placeholder ?? t("automations.entity.add_placeholder", { example: placeholder() })}
            isInvalid={props.invalid}
            value={draft()}
            onChange={(v) => draft.set(v)}
            onPick={() => add()}
          />
        </div>
        <Button size="sm" variant="secondary" onPress={add}>
          <Icon icon={Plus} size={14} />
          {t("common.action.add")}
        </Button>
      </div>
    </div>
  );
}
