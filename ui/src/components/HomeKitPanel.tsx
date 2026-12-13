// HomeKit Bridge entry details: pairing QR / setup code (admins), paired controllers, exposed accessories,
// TVs that need their own accessory-mode entry, the reset-pairing action, and (admins) the sensitive-accessory
// warning: who HomeKit acts as, and the locks / alarms / garage doors left out until opted in.
// i18n: strict
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { For, Show } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { QRCode } from "@rivetjs/ui/qr-code";
import { House, RotateCcw, ShieldAlert, Tv } from "lucide";
import { homekitApi } from "../api/homekit.ts";
import { attempt, entityName, isAdmin } from "../api/store.ts";
import { formatNumber } from "../lib/format.ts";
import { hasKey, t } from "../lib/i18n.ts";
import { confirm } from "./confirm.tsx";
import { Loaded, useLoad } from "./common.tsx";
import { poll } from "./live.tsx";

/** HomeKit accessory kind → its name (`devices.homekit.kind.<kind>`), else the raw kind. */
const kindLabel = (kind: string): string => {
  const k = kind === "media_switch" ? "switch" : kind === "remote_tv" ? "tv" : kind;
  return hasKey(`devices.homekit.kind.${k}`) ? t(`devices.homekit.kind.${k}`) : kind;
};

export function HomeKitPanel(props: { entryId: string; onEntriesChanged: () => void }) {
  const loader = useLoad(() => homekitApi.status(props.entryId));
  const { data: status, reload: load } = loader;
  const busy = signal(false);

  // Pairing happens on the phone: refresh while the panel is open.
  poll(5000, () => void load());

  const reset = async () => {
    const yes = await confirm({
      title: t("devices.homekit.reset_q"),
      body: t("devices.homekit.reset_body"),
      confirmLabel: t("devices.homekit.reset"),
    });
    if (!yes) return;
    const s = await attempt(() => homekitApi.reset(props.entryId), t("devices.homekit.reset_failed"), t("devices.homekit.reset_done"), busy);
    if (s) status.set(s);
  };

  const createTv = async (entityId: string) => {
    const e = await attempt(
      () => homekitApi.createAccessory(entityId),
      t("devices.homekit.tv_failed"),
      t("devices.homekit.tv_created", { name: entityName(entityId) }),
      busy,
    );
    if (e) {
      props.onEntriesChanged();
      void load();
    }
  };

  return (
    <div class="flex flex-col gap-5">
      <Loaded of={loader} label={t("devices.homekit.loading")} keepData>
        {(s) => (
          <>
            <div class="flex flex-wrap items-center gap-2">
              <Chip size="sm" variant="soft" color={s().paired ? "success" : "warning"}>
                {s().paired ? t("devices.homekit.paired") : t("devices.homekit.not_paired")}
              </Chip>
              <Chip size="sm" variant="soft">
                {s().mode === "accessory" ? t("devices.homekit.accessory_mode") : t("devices.homekit.bridge")}
              </Chip>
              <span class="text-xs text-muted">
                {t("devices.homekit.summary", { port: s().port, accessories: s().accessories.length, sessions: s().connections })}
              </span>
            </div>

            {isAdmin() && s().setup_code && s().setup_uri ? (
              <div class="flex flex-col items-center gap-4 rounded-2xl bg-surface-secondary p-4 sm:flex-row sm:items-start">
                <div class="rounded-xl bg-white p-2">
                  {/* Keyed: a reset pairing gets a new setup URI and a fresh code. */}
                  <Show when={s().setup_uri} keyed>
                    {(uri) => <QRCode value={uri()} size={168} aria-label={t("devices.homekit.qr")} />}
                  </Show>
                </div>
                <div class="flex min-w-0 flex-1 flex-col gap-2">
                  <p class="text-xs uppercase tracking-wide text-muted">{t("devices.homekit.setup_code")}</p>
                  <p class="whitespace-nowrap font-mono text-2xl font-semibold tracking-wider tabular-nums sm:text-3xl" dir="ltr">{s().setup_code}</p>
                  <ol class="list-decimal ps-4 text-sm text-muted">
                    <li>{t("devices.homekit.step1")}</li>
                    <li>{t("devices.homekit.step2", { name: s().name })}</li>
                    <li>{t("devices.homekit.step3")}</li>
                  </ol>
                </div>
              </div>
            ) : !isAdmin() ? (
              <Alert status="default">
                <Alert.Content>
                  <Alert.Description>{t("devices.homekit.ask_admin")}</Alert.Description>
                </Alert.Content>
              </Alert>
            ) : null}

            {isAdmin() && (
              <section class="flex flex-col gap-2">
                <h3 class="text-sm font-semibold">{t("devices.homekit.controllers")}</h3>
                {s().controllers?.length ? (
                  <ul class="flex flex-col gap-1">
                    <For each={s().controllers ?? []} by={(c) => c.id}>
                      {(c) => (
                        <li class="flex items-center gap-2 rounded-xl bg-surface-secondary px-3 py-2 text-sm">
                          <Icon icon={House} size={14} class="text-muted" />
                          <span class="min-w-0 flex-1 truncate font-mono text-xs">{c().id}</span>
                          {c().admin && (
                            <Chip size="sm" variant="soft">
                              {t("common.role.admin")}
                            </Chip>
                          )}
                        </li>
                      )}
                    </For>
                  </ul>
                ) : (
                  <p class="text-sm text-muted">{t("devices.homekit.no_controllers")}</p>
                )}
                <div>
                  <Button size="sm" variant="danger-soft" isPending={busy()} onPress={reset}>
                    <Icon icon={RotateCcw} size={14} />
                    {t("devices.homekit.reset")}
                  </Button>
                </div>
              </section>
            )}

            {s().needs_accessory_mode.length > 0 && (
              <section class="flex flex-col gap-2">
                <h3 class="text-sm font-semibold">{t("devices.homekit.tvs_title")}</h3>
                <p class="text-xs text-muted">{t("devices.homekit.tvs_hint")}</p>
                <ul class="flex flex-col gap-1">
                  <For each={s().needs_accessory_mode} by={(id) => id}>
                    {(id) => (
                      <li class="flex items-center gap-2 rounded-xl bg-surface-secondary px-3 py-2 text-sm">
                        <Icon icon={Tv} size={14} class="text-muted" />
                        <span class="min-w-0 flex-1 truncate">{entityName(id())}</span>
                        {isAdmin() && (
                          <Button size="sm" variant="secondary" isPending={busy()} onPress={() => createTv(id())}>
                            {t("devices.homekit.create_accessory")}
                          </Button>
                        )}
                      </li>
                    )}
                  </For>
                </ul>
              </section>
            )}

            {isAdmin() && s().act_as && !s().act_as!.found ? (
              <Alert status="danger">
                <Alert.Content>
                  <Alert.Description>{t("devices.homekit.act_as_gone")}</Alert.Description>
                </Alert.Content>
              </Alert>
            ) : isAdmin() && s().accessories.some((a) => a.sensitive) ? (
              <Alert status="warning">
                <Alert.Content>
                  <Alert.Title>{t("devices.homekit.sensitive_title")}</Alert.Title>
                  <Alert.Description>
                    {t("devices.homekit.sensitive_warning")}{" "}
                    {s().act_as ? t("devices.homekit.act_as", { name: s().act_as!.name ?? s().act_as!.id }) : t("devices.homekit.act_as_missing")}
                  </Alert.Description>
                </Alert.Content>
              </Alert>
            ) : null}

            {s().truncated > 0 && (
              <Alert status="warning">
                <Alert.Content>
                  <Alert.Description>
                    {t("devices.homekit.truncated", { n: s().truncated, limit: formatNumber(150) })}
                  </Alert.Description>
                </Alert.Content>
              </Alert>
            )}

            <section class="flex flex-col gap-2">
              <h3 class="text-sm font-semibold">{t("devices.homekit.exposed", { n: s().accessories.length })}</h3>
              <ul class="flex max-h-64 flex-col gap-1 overflow-y-auto">
                <For each={s().accessories} by={(a) => a.entity_id}>
                  {(a) => (
                    <li class="flex items-center gap-2 px-1 py-1 text-sm">
                      <span class="min-w-0 flex-1 truncate">{a().name}</span>
                      {a().sensitive && (
                        <Chip size="sm" variant="soft" color="warning">
                          <Icon icon={ShieldAlert} size={12} />
                          {t("devices.homekit.sensitive")}
                        </Chip>
                      )}
                      <span class="text-xs text-muted">{kindLabel(a().kind)}</span>
                    </li>
                  )}
                </For>
              </ul>
            </section>

            {isAdmin() && (s().withheld?.length ?? 0) > 0 && (
              <section class="flex flex-col gap-2">
                <h3 class="text-sm font-semibold">{t("devices.homekit.withheld_title")}</h3>
                <p class="text-xs text-muted">{t("devices.homekit.withheld_hint")}</p>
                <ul class="flex max-h-40 flex-col gap-1 overflow-y-auto">
                  <For each={s().withheld ?? []} by={(id) => id}>
                    {(id) => <li class="truncate px-1 py-1 text-sm text-muted">{entityName(id())}</li>}
                  </For>
                </ul>
              </section>
            )}
          </>
        )}
      </Loaded>
    </div>
  );
}
