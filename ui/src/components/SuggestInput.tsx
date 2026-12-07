// Free-text input with suggestions (entity ids, services…) on the Rivet UI ComboBox: replaces `<input list>` +
// `<datalist>`, whose look is the browser's own. Any typed text is kept; picking a suggestion fills it in.
import { computed, signal, untrack } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { clientEffect } from "@rivetjs/runtime/dom";
import { ComboBox } from "@rivetjs/ui/combo-box";
import { FIELD } from "./common.tsx";

export type Suggestion = { id: string; label?: string };

/** Suggestions shown at once: long entity lists stay quick to open and scroll. */
const MAX_SHOWN = 80;

export function SuggestInput(props: {
  id?: string;
  value: string;
  onChange: (v: string) => void;
  /** Called when a suggestion is picked from the list (after `onChange`). */
  onPick?: (id: string) => void;
  options: readonly Suggestion[];
  label?: Content;
  "aria-label"?: string;
  placeholder?: string;
  description?: Content;
  isInvalid?: boolean;
  class?: string;
  /** Ids in monospace (entity ids, services). @default true */
  mono?: boolean;
}) {
  const input = signal(untrack(() => props.value));
  // Parent → field.
  clientEffect(() => {
    const v = props.value;
    untrack(() => input() !== v && input.set(v));
  });
  // Field → parent (typing and picking both change the text).
  clientEffect(() => {
    const v = input();
    untrack(() => v !== props.value && props.onChange(v));
  });
  const shown = computed(() => {
    const all = props.options;
    const q = input().trim().toLowerCase();
    const hits = !q || all.some((o) => o.id === input()) ? all : all.filter((o) => o.id.toLowerCase().includes(q) || (o.label ?? "").toLowerCase().includes(q));
    return hits.slice(0, MAX_SHOWN);
  });
  return (
    <ComboBox
      variant={FIELD}
      class={props.class}
      label={props.label}
      aria-label={props["aria-label"]}
      description={props.description}
      placeholder={props.placeholder}
      isInvalid={props.isInvalid}
      inputValue={input}
      // Selection stays uncontrolled: the combobox then writes the picked id into `input` and keeps the menu closed.
      onSelectionChange={(k) => k != null && props.onPick?.(String(k))}
      items={shown()}
      allowsCustomValue
      menuTrigger="focus"
    >
      {(o: Suggestion) => (
        <ComboBox.Item id={o.id} textValue={o.id}>
          <div class="flex min-w-0 flex-col">
            <span class={["truncate", props.mono !== false && "font-mono text-[13px]"]}>{o.id}</span>
            {o.label && o.label !== o.id && <span class="truncate text-xs text-muted">{o.label}</span>}
          </div>
        </ComboBox.Item>
      )}
    </ComboBox>
  );
}
