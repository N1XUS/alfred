// i18n: strict
// Settings › System › Dashboard resources (admins): JavaScript modules that define custom dashboard cards
// (docs/custom-cards.md). Upload / replace / turn on / off / delete, the hub-wide "load custom cards" switch, and what
// loaded in this window. Adding or turning on code asks first: it runs with the full access of whoever views it.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { ref } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Switch } from "@rivetjs/ui/switch";
import { toast } from "@rivetjs/ui/toast";
import { FileCode, Puzzle, RefreshCw, Trash2, Upload } from "lucide";
import { api } from "../api/client.ts";
import { attempt } from "../api/store.ts";
import type { DashboardResource, DashboardResources } from "../api/types.ts";
import { resourceLoad } from "../lib/customCards.ts";
import { bytes } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { Loaded, Panel, useLoad } from "./common.tsx";
import { confirm } from "./confirm.tsx";

const MAX_DEFAULT = 1024 * 1024;

export function DashboardResourcesPanel() {
  const loader = useLoad(() => api.dashboardResources());
  const { data } = loader;
  const busy = signal("");
  const file = ref<HTMLInputElement>();
  /** Set while picking a file to replace an existing resource. */
  let replacing: DashboardResource | null = null;

  const changed = (v: DashboardResources) => {
    data.set(v);
    // Modules already loaded stay until the page reloads.
    if (resourceLoad().status !== "idle") toast.info(t("admin.resources.reload_hint"));
  };

  const trustBody = () => t("admin.resources.trust_body");

  const pick = (r: DashboardResource | null) => {
    replacing = r;
    const el = file();
    if (!el) return;
    el.value = "";
    el.click();
  };

  const upload = async (f: File | undefined) => {
    if (!f) return;
    const max = data()?.max_bytes ?? MAX_DEFAULT;
    if (f.size > max) return void toast.danger(t("admin.resources.too_large", { size: bytes(max) }));
    const target = replacing;
    replacing = null;
    const name = target?.name ?? f.name.replace(/\.(m?js)$/i, "");
    const ok = await confirm({
      title: target ? t("admin.resources.confirm_replace_title", { name }) : t("admin.resources.confirm_add_title", { name }),
      body: trustBody(),
      confirmLabel: target ? t("admin.resources.replace") : t("admin.resources.add"),
    });
    if (!ok) return;
    busy.set(target?.id ?? "add");
    await attempt(
      async () => {
        const content = await f.text();
        changed(target ? await api.updateDashboardResource(target.id, { content }) : await api.addDashboardResource({ name, content }));
      },
      t("admin.resources.upload_failed"),
      target ? t("admin.resources.replaced") : t("admin.resources.added"),
    );
    busy.set("");
  };

  const toggle = async (r: DashboardResource, on: boolean) => {
    if (on && !(await confirm({ title: t("admin.resources.confirm_enable_title", { name: r.name }), body: trustBody(), confirmLabel: t("admin.resources.enable") }))) {
      // Re-render the switch in its old position.
      data.set({ ...data()! });
      return;
    }
    busy.set(r.id);
    await attempt(async () => changed(await api.updateDashboardResource(r.id, { enabled: on })), t("admin.resources.save_failed"));
    busy.set("");
  };

  const remove = async (r: DashboardResource) => {
    if (!(await confirm({ title: t("admin.resources.confirm_delete_title", { name: r.name }), body: t("admin.resources.confirm_delete_body") }))) return;
    busy.set(r.id);
    await attempt(async () => changed(await api.deleteDashboardResource(r.id)), t("admin.resources.delete_failed"));
    busy.set("");
  };

  const setLoading = async (on: boolean) => {
    if (on && !(await confirm({ title: t("admin.resources.confirm_switch_title"), body: trustBody(), confirmLabel: t("admin.resources.enable") }))) {
      data.set({ ...data()! });
      return;
    }
    busy.set("switch");
    await attempt(async () => changed(await api.dashboardResourceSettings({ disabled: !on })), t("admin.resources.save_failed"));
    busy.set("");
  };

  /** This window's state for one resource: loaded, failed (with why) or not loaded. */
  const windowState = (r: DashboardResource): { label: string; color: "success" | "danger" | "default"; error?: string } | null => {
    const load = resourceLoad();
    if (load.status !== "ready" || !r.enabled) return null;
    const failed = load.failed.find((f) => f.name === r.name);
    if (failed) return { label: t("admin.resources.state_failed"), color: "danger", error: failed.error };
    if (load.loaded.includes(r.name)) return { label: t("admin.resources.state_loaded"), color: "success" };
    return { label: t("admin.resources.state_not_loaded"), color: "default" };
  };

  return (
    <Panel>
      <div class="mb-1 flex flex-wrap items-center justify-between gap-2">
        <h2 class="flex items-center gap-2 font-semibold">
          <Icon icon={Puzzle} size={16} class="text-muted" />
          {t("admin.resources.title")}
        </h2>
        <div class="flex gap-2">
          <input ref={file} type="file" accept=".js,.mjs,text/javascript" class="hidden" onChange={(e) => void upload((e.currentTarget as HTMLInputElement).files?.[0])} />
          <Button size="sm" variant="secondary" isPending={busy() === "add"} onPress={() => pick(null)}>
            <Icon icon={Upload} size={14} />
            {t("admin.resources.upload")}
          </Button>
        </div>
      </div>
      <p class="mb-4 text-sm text-muted">{t("admin.resources.intro")}</p>
      <Loaded of={loader} label={t("admin.resources.title")} isEmpty={() => false}>
        {(v) => (
          <div class="flex flex-col gap-4">
            {v().safe_mode && (
              <Alert status="warning">
                <Alert.Content>
                  <Alert.Title>{t("admin.resources.safe_mode")}</Alert.Title>
                </Alert.Content>
              </Alert>
            )}
            <Switch
              isSelected={() => !v().disabled}
              isDisabled={busy() === "switch"}
              onChange={(on: boolean) => void setLoading(on)}
              label={t("admin.resources.load_switch")}
            />
            <p class="-mt-2 text-xs text-muted">{t("admin.resources.safe_hint")}</p>
            {v().resources.length === 0 ? (
              <p class="py-4 text-center text-sm text-muted">{t("admin.resources.empty")}</p>
            ) : (
              <ul class="flex flex-col divide-y divide-separator rounded-xl border border-separator">
                {v().resources.map((r) => (
                  <li class="flex flex-wrap items-center gap-3 px-3 py-2.5">
                    <Icon icon={FileCode} size={16} class="shrink-0 text-muted" />
                    <div class="min-w-0 flex-1">
                      <p class="flex flex-wrap items-center gap-2 text-sm font-medium">
                        <span class="truncate">{r.name}</span>
                        <Chip size="sm" variant="soft">
                          {r.source === "plugin" ? t("admin.resources.source_plugin", { plugin: r.plugin ?? "" }) : t("admin.resources.source_upload")}
                        </Chip>
                        {(() => {
                          const w = windowState(r);
                          return w ? (
                            <Chip size="sm" variant="soft" color={w.color}>
                              {w.label}
                            </Chip>
                          ) : null;
                        })()}
                      </p>
                      <p class="truncate font-mono text-xs text-muted">
                        {r.url.split("?")[0]}
                        {r.size !== undefined && ` · ${bytes(r.size)}`}
                      </p>
                      {windowState(r)?.error && <p class="text-xs text-danger">{windowState(r)!.error}</p>}
                    </div>
                    <Switch isSelected={() => r.enabled} isDisabled={busy() === r.id} onChange={(on: boolean) => void toggle(r, on)} aria-label={t("admin.resources.enabled_aria", { name: r.name })} />
                    {r.source === "upload" && (
                      <>
                        <Button size="sm" variant="ghost" isIconOnly aria-label={t("admin.resources.replace_aria", { name: r.name })} onPress={() => pick(r)}>
                          <Icon icon={RefreshCw} size={14} />
                        </Button>
                        <Button size="sm" variant="ghost" isIconOnly aria-label={t("admin.resources.delete_aria", { name: r.name })} onPress={() => void remove(r)}>
                          <Icon icon={Trash2} size={14} />
                        </Button>
                      </>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
      </Loaded>
    </Panel>
  );
}
