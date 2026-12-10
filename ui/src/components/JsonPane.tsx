// The JSON tab of a Visual / JSON editor: the text, its parse error, and switching between the two modes.
import { signal, type Signal } from "@rivetjs/reactivity";
import { TextArea } from "@rivetjs/ui/textarea";
import { toast } from "@rivetjs/ui/toast";
import { errorMessage } from "../api/client.ts";
import { FIELD } from "./common.tsx";

export interface JsonMode<T> {
  /** The JSON tab's text. */
  text: Signal<string>;
  /** Parse / validation error of `text` ("" when valid). */
  error: Signal<string>;
  /** Fill the text from `build()` (entering the JSON tab, or after the draft changed elsewhere). */
  open: () => void;
  /** Parse and validate the text; null (and `error` set) when it is not valid. */
  parse: () => T | null;
  /** Leave the JSON tab: apply the parsed text; when invalid toast `failure` and return false. */
  leave: (failure?: string) => boolean;
  /** The text changed since `open()` / `markClean()` (edits not applied to the draft yet). */
  edited: () => boolean;
  /** Take the current text as unchanged (after a load or save). */
  markClean: () => void;
}

/**
 * State of a JSON tab. `build()` gives the value to show, `apply(v)` takes a parsed value back into the visual
 * draft, `validate(v)` checks the parsed JSON (throw an Error with the message) and returns the typed value.
 */
export function createJsonMode<T>(opts: { build: () => unknown; apply: (v: T) => void; validate?: (v: unknown) => T }): JsonMode<T> {
  const text = signal("");
  const error = signal("");
  let base = "";
  const parse = (): T | null => {
    try {
      const raw: unknown = JSON.parse(text());
      const v = opts.validate ? opts.validate(raw) : (raw as T);
      error.set("");
      return v;
    } catch (err) {
      error.set(errorMessage(err));
      return null;
    }
  };
  return {
    text,
    error,
    open: () => {
      text.set(JSON.stringify(opts.build(), null, 2));
      base = text();
      error.set("");
    },
    parse,
    leave: (failure = "Fix the JSON first") => {
      const v = parse();
      if (v === null) {
        toast.danger(failure, { description: error() });
        return false;
      }
      opts.apply(v);
      return true;
    },
    edited: () => text() !== base,
    markClean: () => {
      base = text();
    },
  };
}

/** The JSON text area; re-parses on every keystroke. `status` (when given) shows under it while the text is valid. */
export function JsonPane<T>(props: { mode: JsonMode<T>; label: string; class?: string; status?: string }) {
  const area = (
    <TextArea
      variant={FIELD}
      aria-label={props.label}
      class={`${props.class ?? ""} w-full font-mono text-xs leading-relaxed`}
      spellCheck={false}
      value={() => props.mode.text()}
      onInput={(e) => {
        props.mode.text.set(e.currentTarget.value);
        props.mode.parse();
      }}
    />
  );
  if (props.status === undefined) return area;
  return (
    <div class="flex flex-col gap-3">
      {area}
      {props.mode.error() ? <p class="text-sm text-danger">{props.mode.error()}</p> : <p class="text-xs text-muted">{props.status}</p>}
    </div>
  );
}
