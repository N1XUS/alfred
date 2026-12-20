// "Replace with…" of the device page (admins): pick the new device, see what moves and what cannot, confirm; the toast
// afterwards offers Undo. Hub side: the `device.replace` service (docs/replace-device.md).
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { toast } from "@rivetjs/ui/toast";
import { ArrowLeft, CircleAlert, Replace } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { aiApi } from "../api/mcp.ts";
import { areaById, attempt, devices, refreshDevices, registry } from "../api/store.ts";
import type { Device } from "../api/types.ts";
import { entity } from "../api/ws.ts";
import { t } from "../lib/i18n.ts";
import { replacements, type ReplaceLeft, type ReplaceReport } from "../lib/replace.ts";
import { FormDialog } from "./common.tsx";
import { detailOpen, openDevice, replaceDevice, replaceOpen } from "./entityDialog.ts";
import { Pick } from "./Pick.tsx";

const run = async (old_device_id: string, new_device_id: string, dry_run: boolean) =>
  (await api.callService("device", "replace", { old_device_id, new_device_id, dry_run })).response as ReplaceReport;

async function undo(undoId: string, oldId: string): Promise<void> {
  await attempt(
    async () => {
      await aiApi.undo(undoId);
      await refreshDevices();
      if (detailOpen()) openDevice(oldId);
    },
    t("devices.replace.undo_failed"),
    t("devices.replace.undone"),
  );
}

/** Rendered once, next to the entity / device dialog. */
export function ReplaceDeviceDialog() {
  const pick = signal("");
  const report = signal<ReplaceReport | null>(null);
  const error = signal("");
  const busy = signal(false);

  // As it was when the dialog opened: the devices trade names while it closes.
  const old = signal<Device | null>(null);
  // Computed when the dialog opens, not on every state change.
  const options = signal<{ value: string; label: string }[]>([]);
  clientEffect(() => {
    const id = replaceDevice();
    if (!replaceOpen() || !id) return;
    untrack(() => {
      pick.set("");
      old.set(devices().find((d) => d.id === id) ?? null);
      const list = replacements(id, devices(), registry(), (e) => entity(e)());
      options.set([
        { value: "", label: t("devices.replace.choose") },
        ...list.map((d) => ({ value: d.id, label: [d.name, d.area_id ? areaById().get(d.area_id)?.name : null, d.model].filter(Boolean).join(" · ") })),
      ]);
    });
  });
  clientEffect(() => {
    const next = pick();
    const id = untrack(replaceDevice);
    let live = true;
    report.set(null);
    error.set("");
    if (next && id)
      run(id, next, true)
        .then((r) => live && report.set(r))
        .catch((e) => live && error.set(errorMessage(e)));
    return () => {
      live = false;
    };
  });

  const confirm = async () => {
    const from = old();
    const to = pick();
    if (!from || !to || busy()) return;
    const r = await attempt(() => run(from.id, to, false), t("devices.replace.failed"), undefined, busy);
    if (!r) return;
    replaceOpen.set(false);
    await attempt(refreshDevices);
    openDevice(to);
    const undoId = r.undo_id;
    const show = r.failed?.length ? toast.warning : toast.success;
    show(t("devices.replace.done", { name: from.name }), {
      description: r.failed?.length ? t("devices.replace.not_saved", { names: r.failed.join("; ") }) : t("devices.replace.done_hint"),
      timeout: 15000,
      actionProps: undoId ? { children: t("common.action.undo"), onPress: () => void undo(undoId, from.id) } : undefined,
    });
  };

  return (
    <FormDialog
      open={replaceOpen}
      title={t("devices.replace.title", { name: old()?.name ?? "" })}
      scroll="inside"
      saveIcon={Replace}
      saveLabel={t("devices.replace.confirm")}
      pending={busy()}
      isDisabled={!report()}
      onSave={() => void confirm()}
    >
      <div class="flex flex-col gap-4 text-sm">
        <p class="text-muted">{t("devices.replace.intro")}</p>
        <Pick label={t("devices.replace.pick")} items={options()} value={pick} description={t("devices.replace.pick_hint")} isDisabled={busy()} />
        {() => {
          const r = report();
          if (error()) return <p class="text-danger">{error()}</p>;
          if (!pick()) return null;
          return r ? <Report report={r} /> : <p class="text-muted">{t("devices.replace.checking")}</p>;
        }}
      </div>
    </FormDialog>
  );
}

function Report(props: { report: ReplaceReport }) {
  const r = props.report;
  const refs = [...r.references.automations, ...r.references.scripts, ...r.references.dashboards].map((x) => x.name);
  return (
    <>
      <Group title={t("devices.replace.moves", { n: r.pairs.length })}>
        {r.pairs.map((p) => (
          <li class="flex items-center gap-2 px-3 py-2">
            <span class="min-w-0 flex-1 truncate font-medium text-foreground">{p.name}</span>
            <Icon icon={ArrowLeft} size={14} class="shrink-0 text-muted rtl:-scale-x-100" />
            <span class="min-w-0 flex-1 truncate text-muted">{p.new_name}</span>
          </li>
        ))}
      </Group>
      {r.not_matched.old.length > 0 && (
        <Group title={t("devices.replace.stays", { n: r.not_matched.old.length })}>
          {r.not_matched.old.map((u) => (
            <Left item={u} />
          ))}
        </Group>
      )}
      {r.not_matched.new.length > 0 && (
        <Group title={t("devices.replace.extra", { n: r.not_matched.new.length })}>
          {r.not_matched.new.map((u) => (
            <Left item={u} />
          ))}
        </Group>
      )}
      {refs.length > 0 && <p class="text-muted">{t("devices.replace.references", { names: refs.join(", ") })}</p>}
      {r.new_in_use.length > 0 && (
        <p class="flex items-start gap-1.5 text-warning">
          <Icon icon={CircleAlert} size={14} class="mt-0.5 shrink-0" />
          <span>{t("devices.replace.in_use", { names: r.new_in_use.map((x) => x.name).join(", ") })}</span>
        </p>
      )}
    </>
  );
}

function Group(props: { title: string; children?: Content }) {
  return (
    <section class="flex flex-col gap-2">
      <h3 class="text-xs font-medium uppercase tracking-wide text-muted">{props.title}</h3>
      <ul class="divide-y divide-separator overflow-hidden rounded-2xl border border-separator">{props.children}</ul>
    </section>
  );
}

function Left(props: { item: ReplaceLeft }) {
  const why = () => {
    switch (props.item.reason) {
      case "ambiguous":
        return t("devices.replace.reason.ambiguous", { names: (props.item.candidates ?? []).join(", ") });
      case "no_unique_id":
        return t("devices.replace.reason.no_unique_id");
      default:
        return null;
    }
  };
  return (
    <li class="px-3 py-2">
      <p class="truncate text-foreground">{props.item.name}</p>
      {why() && <p class="text-xs text-muted">{why()}</p>}
    </li>
  );
}
