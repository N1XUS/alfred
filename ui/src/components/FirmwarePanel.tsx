// i18n: strict
// Settings › System › Device firmware (#/settings/system/firmware): every device firmware `update` entity
// (device_class firmware: Shelly, ESPHome, Zigbee2MQTT…), offered updates first. A row opens the entity
// dialog (versions, release notes, Install with progress, Skip). Nothing installs on its own.
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Chip } from "@rivetjs/ui/chip";
import { ChevronRight, Cpu } from "lucide";
import { entityName } from "../api/store.ts";
import type { State } from "../api/types.ts";
import { allStates } from "../api/ws.ts";
import { t } from "../lib/i18n.ts";
import { updateProgress } from "../widgets/helpers/Misc.tsx";
import { Panel } from "./common.tsx";
import { openEntity } from "./entityDialog.ts";

const isFirmware = (s: State) => s.entity_id.startsWith("update.") && s.attributes.device_class === "firmware";

export function FirmwarePanel() {
  const rows = computed(() =>
    allStates()
      .filter(isFirmware)
      .sort((a, b) => Number(b.state === "on") - Number(a.state === "on") || entityName(a.entity_id, a).localeCompare(entityName(b.entity_id, b))),
  );
  const offered = computed(() => rows().filter((r) => r.state === "on").length);
  return (
    <Panel>
      <div class="mb-1 flex items-center justify-between gap-2">
        <h2 class="font-semibold">{t("admin.firmware.title")}</h2>
        {offered() > 0 && (
          <Chip size="sm" variant="soft" color="accent">
            {t("admin.firmware.available", { count: offered() })}
          </Chip>
        )}
      </div>
      <p class="mb-3 text-sm text-muted">{t("admin.firmware.intro")}</p>
      {rows().length === 0 ? (
        <p class="text-sm text-muted">{t("admin.firmware.none")}</p>
      ) : (
        <ul class="divide-y divide-separator overflow-hidden rounded-xl border border-separator">
          <For each={rows} by={(s) => s.entity_id}>
            {(s) => <FirmwareRow st={s()} />}
          </For>
        </ul>
      )}
      {rows().length > 0 && offered() === 0 && <p class="mt-3 text-sm text-muted">{t("admin.firmware.all_current")}</p>}
    </Panel>
  );
}

function FirmwareRow(props: { st: State }) {
  const a = () => props.st.attributes;
  const busy = () => updateProgress(a()).busy;
  const skipped = () => !!a().skipped_version && a().skipped_version === a().latest_version && a().latest_version !== a().installed_version;
  return (
    <li>
      <button type="button" class="flex w-full items-center gap-3 px-3 py-2.5 text-start hover:bg-default/60" onClick={() => openEntity(props.st.entity_id)}>
        <Icon icon={Cpu} size={16} class={["shrink-0", props.st.state === "on" ? "text-accent" : "text-muted"]} />
        <span class="flex min-w-0 flex-1 flex-col gap-1">
          <span class="truncate text-sm text-foreground">{entityName(props.st.entity_id, props.st)}</span>
          <span class="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span class="font-mono text-xs text-muted" dir="ltr">
              {props.st.state === "on"
                ? t("admin.firmware.versions", { installed: String(a().installed_version ?? "–"), latest: String(a().latest_version ?? "–") })
                : String(a().installed_version ?? "–")}
            </span>
            {busy() ? (
              <Chip size="sm" variant="soft" color="warning">
                {t("dashboards.widget.update.installing")}
              </Chip>
            ) : props.st.state === "on" ? (
              <Chip size="sm" variant="soft" color="accent">
                {t("admin.firmware.update")}
              </Chip>
            ) : skipped() ? (
              <Chip size="sm" variant="soft">
                {t("admin.firmware.skipped")}
              </Chip>
            ) : null}
          </span>
        </span>
        <Icon icon={ChevronRight} size={14} class="shrink-0 text-muted rtl:-scale-x-100" />
      </button>
    </li>
  );
}
