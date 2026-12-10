// Create / edit an event (calendar.create_event / update_event). Times are house-local; a repeating event keeps its
// dates (editing them here would move the whole series), only its text changes.
import { signal, type Signal } from "@rivetjs/reactivity";
import { Show } from "@rivetjs/runtime/dom";
import { Input } from "@rivetjs/ui/input";
import { Label } from "@rivetjs/ui/label";
import { Switch } from "@rivetjs/ui/switch";
import { TextArea } from "@rivetjs/ui/textarea";
import { CalendarPlus, Save } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import type { CalendarInfo } from "../../api/types.ts";
import { draftToService, validateDraft, type Draft } from "../../lib/calendar.ts";
import { FIELD, FormDialog } from "../common.tsx";
import { DateInput, TimeInput } from "../DateTimeInputs.tsx";
import { Pick } from "../Pick.tsx";

export function EventForm(props: {
  open: Signal<boolean>;
  draft: Signal<Draft>;
  /** Calendars the user may write to. */
  calendars: () => CalendarInfo[];
  onSaved: () => void;
}) {
  const busy = signal(false);
  const error = signal("");
  const d = () => props.draft();
  const set = <K extends keyof Draft>(k: K, v: Draft[K]) => {
    error.set("");
    props.draft.update((x) => ({ ...x, [k]: v }));
  };
  const editing = () => !!d().uid;
  const save = async () => {
    const problem = validateDraft(d());
    if (problem) return error.set(problem);
    busy.set(true);
    try {
      await api.callService("calendar", editing() ? "update_event" : "create_event", draftToService(d()));
      props.open.set(false);
      props.onSaved();
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      busy.set(false);
    }
  };
  const calendarName = () => props.calendars().find((c) => c.entity_id === d().entityId)?.name ?? d().entityId;

  return (
    <FormDialog
      open={props.open}
      title={editing() ? "Edit event" : "New event"}
      saveLabel={editing() ? "Save" : "Add event"}
      saveIcon={editing() ? Save : CalendarPlus}
      pending={busy()}
      onSave={() => void save()}
    >
      <div class="flex flex-col gap-4">
        {() =>
          editing() ? (
            <p class="text-sm text-muted">
              Calendar: <span class="text-foreground">{calendarName()}</span>
            </p>
          ) : (
            <Pick
              label="Calendar"
              items={props.calendars().map((c) => ({ value: c.entity_id, label: c.name }))}
              value={d().entityId}
              onChange={(v) => set("entityId", v)}
            />
          )
        }
        <div class="flex flex-col gap-1">
          <Label for="cal-ev-title" isRequired class="text-sm">
            Title
          </Label>
          <Input variant={FIELD} id="cal-ev-title" autoComplete="off" placeholder="e.g. Dentist" value={() => d().summary} onInput={(e) => set("summary", e.currentTarget.value)} />
        </div>
        <Show
          when={() => !(editing() && d().recurring)}
          fallback={<p class="rounded-lg bg-default px-3 py-2 text-sm text-muted">This event repeats. Its title, place and notes change for every occurrence; to move the series, ask Alfred.</p>}
        >
          {() => (
            <div class="flex flex-col gap-3">
              <Switch isSelected={() => d().allDay} onChange={(v: boolean) => set("allDay", v)} label="All day" />
              <div class="grid grid-cols-[1fr_auto] items-end gap-2">
                <div class="flex flex-col gap-1">
                  <Label class="text-sm">{d().allDay ? "First day" : "Starts"}</Label>
                  <DateInput aria-label="Start date" value={() => d().startDate} onChange={(v) => set("startDate", v)} />
                </div>
                {() => !d().allDay && <TimeInput aria-label="Start time" class="w-24" value={() => d().startTime} onChange={(v) => set("startTime", v)} />}
              </div>
              <div class="grid grid-cols-[1fr_auto] items-end gap-2">
                <div class="flex flex-col gap-1">
                  <Label class="text-sm">{d().allDay ? "Last day" : "Ends"}</Label>
                  <DateInput aria-label="End date" value={() => d().endDate} onChange={(v) => set("endDate", v)} />
                </div>
                {() => !d().allDay && <TimeInput aria-label="End time" class="w-24" value={() => d().endTime} onChange={(v) => set("endTime", v)} />}
              </div>
            </div>
          )}
        </Show>
        <div class="flex flex-col gap-1">
          <Label for="cal-ev-location" class="text-sm">
            Place
          </Label>
          <Input variant={FIELD} id="cal-ev-location" autoComplete="off" value={() => d().location} onInput={(e) => set("location", e.currentTarget.value)} />
        </div>
        <div class="flex flex-col gap-1">
          <Label for="cal-ev-notes" class="text-sm">
            Notes
          </Label>
          <TextArea variant={FIELD} id="cal-ev-notes" class="min-h-[4.5rem] w-full" value={() => d().description} onInput={(e) => set("description", e.currentTarget.value)} />
        </div>
        {() => error() && <p class="text-sm text-danger" role="alert">{error()}</p>}
      </div>
    </FormDialog>
  );
}
