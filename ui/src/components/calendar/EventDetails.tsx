// One event: when, calendar, place, notes; Edit / Delete when its calendar is writable for this user.
import { Icon } from "@rivetjs/kit/icon";
import { signal, type Signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { AlignLeft, Clock, MapPin, Pencil, Repeat, Trash2 } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { eventWhen, repeatText, type CalEvent } from "../../lib/calendar.ts";
import { houseTimeZone } from "../../lib/format.ts";
import { confirm } from "../confirm.tsx";
import { toast } from "@rivetjs/ui/toast";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import type { IconData } from "../../lib/icons.ts";

export function EventDetails(props: { open: Signal<boolean>; event: () => CalEvent | null; onEdit: (e: CalEvent) => void; onDeleted: () => void }) {
  const busy = signal(false);
  const remove = async (e: CalEvent) => {
    const ok = await confirm({
      title: `Delete "${e.summary}"?`,
      body: e.rrule ? "This event repeats: every occurrence is deleted." : `It is removed from ${e.calendarName}.`,
    });
    if (!ok) return;
    busy.set(true);
    try {
      await api.callService("calendar", "delete_event", { entity_id: e.entityId, uid: e.uid });
      props.open.set(false);
      toast.success("Event deleted", { description: e.summary });
      props.onDeleted();
    } catch (err) {
      toast.danger("Couldn't delete the event", { description: errorMessage(err), timeout: 7000 });
    } finally {
      busy.set(false);
    }
  };

  return (
    <Modal.Content isOpen={props.open} size="sm">
      {() => {
        const e = props.event();
        if (!e) return null;
        return (
          <>
            <Modal.Header>
              <Modal.Heading class="pr-8">{e.summary}</Modal.Heading>
              <p class="mt-1 flex items-center gap-2 text-sm text-muted">
                <span class="size-2.5 shrink-0 rounded-full" style={{ background: e.color }} aria-hidden="true" />
                {e.calendarName}
              </p>
            </Modal.Header>
            <Modal.Body>
              <dl class="flex flex-col gap-3 text-sm">
                <Row icon={Clock} label="When">
                  {eventWhen(e, houseTimeZone())}
                </Row>
                {e.rrule && (
                  <Row icon={Repeat} label="Repeats">
                    {repeatText(e.rrule)}
                  </Row>
                )}
                {e.location && (
                  <Row icon={MapPin} label="Place">
                    {e.location}
                  </Row>
                )}
                {e.description && (
                  <Row icon={AlignLeft} label="Notes">
                    <span class="whitespace-pre-line">{e.description}</span>
                  </Row>
                )}
              </dl>
              {!e.writable && <p class="mt-4 text-xs text-muted">This calendar is read-only here.</p>}
            </Modal.Body>
            <Modal.Footer>
              {e.writable ? (
                <>
                  <Button variant="danger-soft" isPending={busy()} onPress={() => void remove(e)}>
                    <Icon icon={Trash2} size={14} />
                    Delete
                  </Button>
                  <Button variant="primary" onPress={() => props.onEdit(e)}>
                    <Icon icon={Pencil} size={14} />
                    Edit
                  </Button>
                </>
              ) : (
                <Button slot="close" variant="secondary">
                  Close
                </Button>
              )}
            </Modal.Footer>
          </>
        );
      }}
    </Modal.Content>
  );
}

function Row(props: { icon: IconData; label: string; children: Content }) {
  return (
    <div class="flex items-start gap-3">
      <dt class="mt-0.5 text-muted">
        <Icon icon={props.icon} size={16} title={props.label} />
      </dt>
      <dd class="min-w-0 flex-1 text-foreground">{props.children}</dd>
    </div>
  );
}
