import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { ComboBox } from "@rivetjs/ui/combo-box";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { FIELD } from "./common.tsx";

type Zone = { id: string; name: string };

/** "UTC+02:00" for a zone right now ("UTC" for zero offset). */
function offsetLabel(tz: string): string {
  try {
    const part = new Intl.DateTimeFormat("en-US", { timeZone: tz, timeZoneName: "longOffset" })
      .formatToParts(new Date())
      .find((p) => p.type === "timeZoneName")?.value;
    return part === "GMT" ? "UTC" : (part ?? "").replace("GMT", "UTC");
  } catch {
    return "";
  }
}

/**
 * Searchable time zone picker (IANA names). Type "riga", "berlin" or "utc+2" to filter.
 * `value` is the two-way IANA name signal.
 */
export function TimeZonePicker(props: { value: Signal<string>; label?: string; description?: Content; isReadOnly?: boolean }) {
  const zones = signal<Zone[]>([{ id: untrack(props.value), name: untrack(props.value).replace(/_/g, " ") }]);
  const selected = signal<string | number | null>(untrack(props.value));
  const input = signal("");

  // `items` makes the list controlled, so filter here: match words anywhere ("riga", "new york",
  // "utc+2"); the selected zone's own label shows the whole list.
  const shown = computed(() => {
    const all = zones();
    const q = input().trim().toLowerCase();
    const cur = all.find((z) => z.id === selected());
    if (!q || (cur && cur.name.toLowerCase() === q)) return all;
    const words = q.replace(/_/g, " ").split(/\s+/);
    const norm = (t: string) => t.toLowerCase().replace(/[_/]/g, " ").replace(/utc\+0?(\d)/g, "utc+$1 utc+0$1").replace(/utc-0?(\d)/g, "utc-$1 utc-0$1");
    return all.filter((z) => {
      const n = norm(z.name);
      return words.every((w) => n.includes(w));
    });
  });

  // The zone list only exists in the browser (Intl), so build it there.
  clientEffect(() => {
    const ids = (Intl as unknown as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf?.("timeZone") ?? [];
    const cur = untrack(props.value);
    const all = ids.includes(cur) || !cur ? ids : [cur, ...ids];
    zones.set(
      (all.length ? all : [cur]).map((id) => {
        const off = offsetLabel(id);
        return { id, name: `${id.replace(/_/g, " ")}${off ? ` (${off})` : ""}` };
      }),
    );
  });

  // Controlled input text: show the chosen zone's label once picked (and on load).
  clientEffect(() => {
    const k = selected();
    const z = zones().find((x) => x.id === k);
    if (z) untrack(() => input.set(z.name));
  });

  clientEffect(() => {
    const k = selected();
    if (k != null && String(k) !== untrack(props.value)) props.value.set(String(k));
  });

  return (
    <ComboBox
      variant={FIELD}
      label={props.label ?? "Time zone"}
      description={props.description}
      placeholder="Search city or UTC offset"
      selectedKey={selected}
      inputValue={input}
      items={shown()}
      menuTrigger="focus"
      isReadOnly={props.isReadOnly}
    >
      {(z: Zone) => (
        <ComboBox.Item id={z.id} textValue={z.name}>
          {z.name}
        </ComboBox.Item>
      )}
    </ComboBox>
  );
}
