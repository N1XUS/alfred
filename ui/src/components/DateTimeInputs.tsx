// Rivet replacements for native `<input type="time" | "date" | "number">`. Each takes and reports the same plain value the native
// input did (strings "HH:MM[:SS]" / "YYYY-MM-DD", numbers), so call sites keep their data shape.
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Calendar } from "@rivetjs/ui/calendar";
import { DateField } from "@rivetjs/ui/date-field";
import { DatePicker } from "@rivetjs/ui/date-picker";
import { NumberField } from "@rivetjs/ui/number-field";
import { TimeField } from "@rivetjs/ui/time-field";
import { FIELD, FIELD_CLASS } from "./common.tsx";

type Variant = "primary" | "secondary";

/** "H:MM", "HH:MM" or "HH:MM:SS" → "HH:MM:SS" (the cdk string form); anything else → null. */
function timeString(s: string): string | null {
  const m = /^(\d{1,2}):(\d{2})(?::(\d{2}))?$/.exec(s.trim());
  if (!m || Number(m[1]) > 23 || Number(m[2]) > 59) return null;
  return `${m[1].padStart(2, "0")}:${m[2]}:${m[3] ?? "00"}`;
}

/** 24-hour time field. Reports "HH:MM" (or "HH:MM:SS" with `seconds`), "" when cleared. */
export function TimeInput(props: {
  value: () => string;
  onChange: (v: string) => void;
  seconds?: boolean;
  id?: string;
  "aria-label"?: string;
  variant?: Variant;
  class?: string;
  isDisabled?: boolean;
}) {
  const v = signal<string | null>(timeString(untrack(props.value)));
  clientEffect(() => {
    const next = timeString(props.value());
    if (next !== untrack(v)) v.set(next);
  });
  return (
    <TimeField
      id={props.id}
      class={props.class}
      aria-label={props["aria-label"]}
      isDisabled={props.isDisabled}
      value={v}
      hourCycle={24}
      shouldForceLeadingZeros
      granularity={props.seconds ? "second" : "minute"}
      onChange={(t) => {
        if (!t) return props.onChange("");
        // A pasted multi-digit run can overflow a segment (hour 2145): ignore it instead of saving garbage.
        const s = timeString(String(t));
        if (s) props.onChange(props.seconds ? s : s.slice(0, 5));
      }}
    >
      <TimeField.Group variant={props.variant ?? FIELD}>
        <TimeField.Input>{(seg) => <TimeField.Segment segment={seg} />}</TimeField.Input>
      </TimeField.Group>
    </TimeField>
  );
}

const ISO_DAY = /^\d{4}-\d{2}-\d{2}$/;

/** Date field with a calendar popover. Reports "YYYY-MM-DD". */
export function DateInput(props: {
  value: () => string;
  onChange: (v: string) => void;
  max?: string;
  id?: string;
  "aria-label"?: string;
  variant?: Variant;
  class?: string;
}) {
  const v = signal<string | null>(ISO_DAY.test(untrack(props.value)) ? untrack(props.value) : null);
  clientEffect(() => {
    const next = props.value();
    if (ISO_DAY.test(next) && next !== untrack(v)) v.set(next);
  });
  return (
    <DatePicker
      id={props.id}
      class={props.class}
      aria-label={props["aria-label"]}
      value={v}
      maxValue={props.max}
      shouldForceLeadingZeros
      onChange={(d) => d && props.onChange(String(d).slice(0, 10))}
    >
      <DateField.Group variant={props.variant ?? FIELD}>
        <DateField.Input>{(seg) => <DateField.Segment segment={seg} />}</DateField.Input>
        <DateField.Suffix>
          <DatePicker.Trigger>
            <DatePicker.TriggerIndicator />
          </DatePicker.Trigger>
        </DateField.Suffix>
      </DateField.Group>
      <DatePicker.Popover>
        <Calendar aria-label={props["aria-label"] ?? "Calendar"}>
          <Calendar.Header>
            <Calendar.NavButton slot="previous" />
            <Calendar.Heading />
            <Calendar.NavButton slot="next" />
          </Calendar.Header>
          <Calendar.Grid>
            <Calendar.GridHeader>{(day) => <Calendar.HeaderCell>{day}</Calendar.HeaderCell>}</Calendar.GridHeader>
            <Calendar.GridBody>{(date) => <Calendar.Cell date={date} />}</Calendar.GridBody>
          </Calendar.Grid>
        </Calendar>
      </DatePicker.Popover>
    </DatePicker>
  );
}

/** Number field. `onChange` gets the number, or null when cleared. */
export function NumInput(props: {
  value: () => number | undefined;
  onChange: (v: number | null) => void;
  min?: number;
  max?: number;
  step?: number;
  id?: string;
  "aria-label"?: string;
  placeholder?: string;
  class?: string;
  inputClass?: string;
  variant?: Variant;
}) {
  return (
    <NumberField
      id={props.id}
      class={[(props.variant ?? FIELD) === "secondary" && FIELD_CLASS.numberField, props.class].filter(Boolean).join(" ")}
      aria-label={props["aria-label"]}
      value={props.value() ?? Number.NaN}
      minValue={props.min}
      maxValue={props.max}
      step={props.step}
      formatOptions={{ maximumFractionDigits: 6, useGrouping: false }}
      onChange={(n: number) => props.onChange(Number.isFinite(n) ? n : null)}
    >
      <NumberField.Group>
        <NumberField.Input class={props.inputClass ?? "w-full min-w-0"} placeholder={props.placeholder} />
      </NumberField.Group>
    </NumberField>
  );
}
