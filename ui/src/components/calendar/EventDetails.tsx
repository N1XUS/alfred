// i18n: strict
// One event: when, calendar, place, notes; Edit / Delete when its calendar is writable for this user.
import { Icon } from "@rivetjs/kit/icon";
import { signal, type Signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { AlignLeft, Clock, MapPin, Pencil, Repeat, Trash2 } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { eventWhen, repeatText, type CalEvent } from "../../lib/calendar.ts";
import { houseTimeZone } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";
import { confirm } from "../confirm.tsx";
import { toast } from "@rivetjs/ui/toast";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import type { IconData } from "../../lib/icons.ts";

export function EventDetails(props: { open: Signal<boolean>; event: () => CalEvent | null; onEdit: (e: CalEvent) => void; onDeleted: () => void }) {
  const busy = signal(false);
  const remove = async (e: CalEvent) => {
    const ok = await confirm({
      title: t("calendar.details.delete_q", { title: e.summary }),
      body: e.rrule ? t("calendar.details.delete_series") : t("calendar.details.delete_body", { calendar: e.calendarName }),
    });
    if (!ok) return;
    busy.set(true);
    try {
      await api.callService("calendar", "delete_event", { entity_id: e.entityId, uid: e.uid });
      props.open.set(false);
      toast.success(t("calendar.details.deleted"), { description: e.summary });
      props.onDeleted();
    } catch (err) {
      toast.danger(t("calendar.details.delete_failed"), { description: errorMessage(err), timeout: 7000 });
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
              <Modal.Heading class="pe-8">{e.summary}</Modal.Heading>
              <p class="mt-1 flex items-center gap-2 text-sm text-muted">
                <span class="size-2.5 shrink-0 rounded-full" style={{ background: e.color }} aria-hidden="true" />
                {e.calendarName}
              </p>
            </Modal.Header>
            <Modal.Body>
              <dl class="flex flex-col gap-3 text-sm">
                <Row icon={Clock} label={t("calendar.details.when")}>
                  {eventWhen(e, houseTimeZone())}
                </Row>
                {e.rrule && (
                  <Row icon={Repeat} label={t("calendar.details.repeats")}>
                    {repeatText(e.rrule)}
                  </Row>
                )}
                {e.location && (
                  <Row icon={MapPin} label={t("calendar.details.place")}>
                    {e.location}
                  </Row>
                )}
                {e.description && (
                  <Row icon={AlignLeft} label={t("calendar.details.notes")}>
                    <span class="whitespace-pre-line">{e.description}</span>
                  </Row>
                )}
              </dl>
              {!e.writable && <p class="mt-4 text-xs text-muted">{t("calendar.details.read_only")}</p>}
            </Modal.Body>
            <Modal.Footer>
              {e.writable ? (
                <>
                  <Button variant="danger-soft" isPending={busy()} onPress={() => void remove(e)}>
                    <Icon icon={Trash2} size={14} />
                    {t("common.action.delete")}
                  </Button>
                  <Button variant="primary" onPress={() => props.onEdit(e)}>
                    <Icon icon={Pencil} size={14} />
                    {t("common.action.edit")}
                  </Button>
                </>
              ) : (
                <Button slot="close" variant="secondary">
                  {t("common.action.close")}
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
