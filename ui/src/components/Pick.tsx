// A Rivet UI Select over `{value, label}` options with the NativeSelect-style API this app uses everywhere:
// `value` is either a two-way string signal or a plain (controlled) string, `onChange` gets the picked value, "" is a
// normal option value.
import { signal, untrack, type Signal } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Description } from "@rivetjs/ui/description";
import { Select } from "@rivetjs/ui/select";
import { FIELD_CLASS } from "./common.tsx";

export type PickItem = { value: string; label: string; isDisabled?: boolean };

/** Select keys cannot be empty: "" maps to this key and back. */
const EMPTY = "__empty__";
const toKey = (v: string) => (v === "" ? EMPTY : v);
const fromKey = (k: string | number | null) => (k == null || k === EMPTY ? "" : String(k));
const isSig = (v: unknown): v is Signal<string> => typeof v === "function" && "set" in v;

export function Pick(props: {
  label?: Content;
  "aria-label"?: string;
  items: readonly PickItem[];
  /** Two-way signal, or a plain value (then the parent updates it from `onChange`). */
  value: Signal<string> | string;
  description?: Content;
  class?: string;
  isDisabled?: boolean;
  /** Accepted for NativeSelect compatibility; the Select already fills its container. */
  fullWidth?: boolean;
  /** Ignored: the field look comes from FIELD_CLASS. */
  variant?: string;
  /** Fires on user picks only (not when `value` is set from code). */
  onChange?: (v: string) => void;
}) {
  const current = (): string => {
    const v = props.value;
    return isSig(v) ? v() : v;
  };
  const key = signal<string | number | null>(toKey(untrack(current)));
  // Follow the value from outside (signal writes, re-rendered plain values).
  clientEffect(() => {
    const k = toKey(current());
    untrack(() => key() !== k && key.set(k));
  });
  return (
    <div class={props.class ? `flex flex-col gap-1 ${props.class}` : "flex flex-col gap-1"}>
      <Select
        class={FIELD_CLASS.select}
        label={props.label}
        aria-label={props["aria-label"]}
        isDisabled={props.isDisabled}
        items={props.items.map((i) => ({ id: toKey(i.value), label: i.label, isDisabled: i.isDisabled }))}
        value={key}
        onChange={(k: string | number | null) => {
          const v = fromKey(k);
          if (v === untrack(current)) return;
          const target = props.value;
          if (isSig(target)) target.set(v);
          props.onChange?.(v);
          // Controlled: show what the owner kept (an "Add…" picker resets itself to "").
          queueMicrotask(() => key.set(toKey(untrack(current))));
        }}
      >
        {(i: { id: string; label: string; isDisabled?: boolean }) => (
          <Select.Item id={i.id} textValue={i.label} isDisabled={i.isDisabled}>
            {i.label}
          </Select.Item>
        )}
      </Select>
      {props.description && <Description>{props.description}</Description>}
    </div>
  );
}
