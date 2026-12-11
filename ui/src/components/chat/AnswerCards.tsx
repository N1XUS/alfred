// i18n: strict
// Answer cards under an assistant reply (read-tool `ui_hint`s, docs/mcp.md "UI hints"): charts, camera, agenda,
// weather, firmware, location, prices, media, diagnostics. Hints carry only parameters; every card reads live data
// (states from the WebSocket store, already filtered to what the user may see) and shows a quiet "no longer
// available" line when its entity is gone. Charts, the map and the widget-based cards are lazy chunks.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { For, lazyComponent } from "@rivetjs/runtime/dom";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { Cpu, Download, FileDown } from "lucide";
import type { AnswerHint } from "../../api/hints.ts";
import { callService, entityName, isAdmin, isUnavailable } from "../../api/store.ts";
import { entitiesLoaded, entity } from "../../api/ws.ts";
import { downloadDeviceDiagnostics, downloadEntryDiagnostics, downloadHubDiagnostics } from "../../api/flows.ts";
import { attempt } from "../../api/store.ts";
import { chunkLoaded } from "../../lib/chunks.ts";
import { t } from "../../lib/i18n.ts";
import { num } from "../../widgets/caps.ts";
import { UPDATE_INSTALL, updateProgress } from "../../widgets/helpers/Misc.tsx";
import { lazyOptions } from "../common.tsx";
import { confirm } from "../confirm.tsx";
import { openEntity } from "../entityDialog.ts";

/** Kinds rendered here (the `entities` kind becomes live chips in ChatThread). */
export const CARD_KINDS = new Set(["chart", "camera", "agenda", "weather", "firmware", "location", "prices", "media", "diagnostics"]);

/** Card width in the chat bubble: full on phones, capped on wide screens. */
export const CARD = "w-full max-w-md";

const skeleton = (h: string) => lazyOptions(() => <Skeleton class={`${CARD} ${h} rounded-2xl`} />, "this card"); // i18n-ignore

const AnswerChart = lazyComponent(
  () => import("./AnswerChart.tsx"),
  (m) => chunkLoaded(m).AnswerChart,
  skeleton("h-48"),
);
const AnswerMap = lazyComponent(
  () => import("./AnswerMap.tsx"),
  (m) => chunkLoaded(m).AnswerMap,
  skeleton("h-56"),
);
const AnswerWidget = lazyComponent(
  () => import("./AnswerWidgets.tsx"),
  (m) => chunkLoaded(m).AnswerWidget,
  skeleton("h-36"),
);

function cardKey(h: AnswerHint, i: number): string {
  return `${h.kind}:${i}:${"entity_id" in h ? h.entity_id : "entity_ids" in h ? h.entity_ids.join(",") : ""}`;
}

export function AnswerCards(props: { hints: AnswerHint[]; class?: string }) {
  return (
    <>
      {props.hints.length > 0 && (
        <div class={["flex flex-col gap-2", props.class]}>
          <For each={props.hints.map((h, i) => ({ key: cardKey(h, i), h }))} by={(x) => x.key}>
            {(x) => <Card hint={x().h} />}
          </For>
        </div>
      )}
    </>
  );
}

function Card(props: { hint: AnswerHint }) {
  const h = props.hint;
  switch (h.kind) {
    case "chart":
      return <AnswerChart hint={h} />;
    case "location":
      return (
        <Present ids={h.entity_ids}>
          <AnswerMap entityIds={h.entity_ids} />
        </Present>
      );
    case "camera":
    case "agenda":
    case "weather":
    case "prices":
    case "media":
      return (
        <Present ids={[h.entity_id]}>
          <AnswerWidget hint={h} />
        </Present>
      );
    case "firmware":
      return <FirmwareCard ids={h.entity_ids} />;
    case "diagnostics":
      return <DiagnosticsCard scope={h.scope} id={h.id} />;
    default:
      return null;
  }
}

/** Whether a hinted entity is gone (states loaded and it is not among them). */
export function gone(id: string): boolean {
  return entitiesLoaded() && !entity(id)();
}

/** Quiet line in place of a card whose entity no longer exists (or is no longer visible). */
export function Gone(props: { name: string }) {
  return <p class="text-xs text-muted">{t("chat.cards.gone", { name: props.name })}</p>;
}

/** Children while at least one of `ids` exists, else the quiet "no longer available" line. */
function Present(props: { ids: string[]; children?: Content }) {
  return <>{() => (props.ids.every(gone) ? <Gone name={props.ids[0]} /> : props.children)}</>;
}

// ---------- firmware ----------

function FirmwareCard(props: { ids: string[] }) {
  return (
    <ul class={[CARD, "divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface"]}>
      {props.ids.map((id) => (
        <FirmwareRow entityId={id} />
      ))}
    </ul>
  );
}

function FirmwareRow(props: { entityId: string }) {
  const st = entity(props.entityId);
  const a = () => st()?.attributes ?? {};
  const busy = () => updateProgress(a()).busy;
  const starting = signal(false);
  // Install is an admin action (the hub enforces it too); others open the dialog for details.
  const canInstall = () => isAdmin() && st()?.state === "on" && ((num(a().supported_features) ?? 0) & UPDATE_INSTALL) !== 0 && !isUnavailable(st()) && !busy();
  const install = async () => {
    const ok = await confirm({
      title: t("dashboards.widget.update.install_q", { version: String(a().latest_version ?? ""), name: entityName(props.entityId, st()) }),
      body: t("dashboards.widget.update.install_body"),
      confirmLabel: t("dashboards.widget.update.install"),
    });
    if (!ok) return;
    starting.set(true);
    await callService("update", "install", { entity_id: props.entityId });
    starting.set(false);
  };
  return (
    <li class="flex flex-wrap items-center gap-x-3 gap-y-1.5 px-3 py-2">
      {() =>
        gone(props.entityId) ? (
          <Gone name={props.entityId} />
        ) : (
          <>
            <Icon icon={Cpu} size={16} class={["shrink-0", st()?.state === "on" ? "text-accent" : "text-muted"]} />
            <button type="button" class="flex min-w-[8rem] flex-1 flex-col text-start" onClick={() => openEntity(props.entityId)}>
              <span class="truncate text-sm text-foreground">{entityName(props.entityId, st())}</span>
              <span class="font-mono text-xs text-muted" dir="ltr">
                {st()?.state === "on"
                  ? t("admin.firmware.versions", { installed: String(a().installed_version ?? "–"), latest: String(a().latest_version ?? "–") })
                  : String(a().installed_version ?? "–")}
              </span>
            </button>
            {busy() ? (
              <Chip size="sm" variant="soft" color="warning">
                {t("dashboards.widget.update.installing")}
              </Chip>
            ) : canInstall() ? (
              <Button size="sm" variant="primary" isPending={starting()} onPress={() => void install()}>
                <Icon icon={Download} size={14} />
                {t("dashboards.widget.update.install")}
              </Button>
            ) : st()?.state === "on" ? (
              <Chip size="sm" variant="soft" color="accent">
                {t("admin.firmware.update")}
              </Chip>
            ) : (
              <Chip size="sm" variant="soft">
                {t("chat.cards.up_to_date")}
              </Chip>
            )}
          </>
        )
      }
    </li>
  );
}

// ---------- diagnostics ----------

function DiagnosticsCard(props: { scope: "hub" | "config_entry" | "device"; id: string | null }) {
  const busy = signal(false);
  const download = () =>
    void attempt(
      () =>
        props.scope === "device" && props.id
          ? downloadDeviceDiagnostics(props.id)
          : props.scope === "config_entry" && props.id
            ? downloadEntryDiagnostics({ entry_id: props.id, domain: "entry" })
            : downloadHubDiagnostics(),
      t("devices.integration.diagnostics_failed"),
      undefined,
      busy,
    );
  return (
    <>
      {isAdmin() && (
        <div class={[CARD, "flex items-center gap-3 rounded-2xl border border-separator bg-surface px-3 py-2"]}>
          <Icon icon={FileDown} size={16} class="shrink-0 text-accent" />
          <span class="min-w-0 flex-1 truncate text-sm">
            {props.scope === "hub" ? t("chat.cards.diagnostics_hub") : props.scope === "device" ? t("chat.cards.diagnostics_device") : t("chat.cards.diagnostics_entry")}
          </span>
          <Button size="sm" variant="secondary" isPending={busy()} onPress={download}>
            <Icon icon={Download} size={14} />
            {t("chat.cards.download")}
          </Button>
        </div>
      )}
    </>
  );
}
