// i18n: strict
// Settings → System: update the hub without SSH / sudo. One tap installs the newest signed release (checked
// against the release key before anything is staged); an uploaded release archive works too, with its `.sig`
// (owner only; unsigned builds only with the owner's developer switch). The root update helper (set up once by
// scripts/install.sh) installs it, restarts the hub and rolls back if it does not come up.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Switch } from "@rivetjs/ui/switch";
import { toast } from "@rivetjs/ui/toast";
import { Download, RefreshCw, ShieldCheck, Upload } from "lucide";
import { api } from "../api/client.ts";
import type { UpdateStatus } from "../api/types.ts";
import { relativeTime } from "../lib/format.ts";
import { hubText, t } from "../lib/i18n.ts";
import { Panel } from "./common.tsx";
import { attempt, isOwner } from "../api/store.ts";

type UpdateState = NonNullable<UpdateStatus["last"]>["state"];

/** Chip per helper verdict: catalog key + color (translated at render). */
const STATE: Record<UpdateState, { key: string; color: "success" | "warning" | "danger" | "default" }> = {
  installing: { key: "admin.update.state.installing", color: "warning" },
  installed: { key: "admin.update.state.installed", color: "success" },
  unchanged: { key: "admin.update.state.unchanged", color: "default" },
  rejected: { key: "admin.update.state.rejected", color: "danger" },
  rolled_back: { key: "admin.update.state.rolled_back", color: "danger" },
  failed: { key: "admin.update.state.failed", color: "danger" },
};

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

export function UpdatePanel() {
  const status = signal<UpdateStatus | null>(null);
  const busy = signal<"" | "uploading" | "checking" | "downloading" | "restarting">("");
  const input = ref<HTMLInputElement>();

  const load = async () => {
    try {
      status.set(await api.updateStatus());
    } catch {
      status.set(null);
    }
  };
  clientEffect(() => {
    void load();
  });

  /** After staging: wait for the hub to go away and come back, then show the helper's verdict. */
  const waitForResult = async (before: string | undefined) => {
    busy.set("restarting");
    for (let i = 0; i < 60; i++) {
      await sleep(2000);
      try {
        const s = await api.updateStatus();
        if (s.last && s.last.at !== before && s.last.state !== "installing") {
          status.set(s);
          if (s.last.state === "installed") toast.success(t("admin.update.updated"), { description: t("admin.update.reloading") });
          else toast.danger(t("admin.update.not_installed_state", { state: s.last.state }), { description: hubText(s.last, "message") });
          busy.set("");
          if (s.last.state === "installed") setTimeout(() => location.reload(), 1200);
          return;
        }
      } catch {
        // Hub restarting.
      }
    }
    busy.set("");
    toast.danger(t("admin.update.no_answer"), { description: t("admin.update.no_answer_hint") });
  };

  const checkNow = async () => {
    busy.set("checking");
    await attempt(async () => {
      const s = await api.checkUpdate();
      status.set(s);
      const c = s.release.check;
      if (c?.error) toast.danger(t("admin.update.check_failed"), { description: hubText(c, "error") });
      else if (!c?.available) toast(t("admin.update.up_to_date_toast"), { description: t("admin.update.version", { version: s.version }) });
    }, t("admin.update.check_failed"));
    busy.set("");
  };

  const installNow = async () => {
    busy.set("downloading");
    const before = status()?.last?.at;
    const ok = await attempt(async () => {
      status.set(await api.installUpdate());
      await waitForResult(before);
      return true;
    }, t("admin.update.install_failed"));
    if (!ok) busy.set("");
  };

  /** The build (release archive or binary) and, optionally, its detached `.sig`, picked together. */
  const pick = async (list: FileList | null | undefined) => {
    const files = Array.from(list ?? []);
    if (!files.length) return;
    const isSig = (f: File) => f.name.toLowerCase().endsWith(".sig");
    const builds = files.filter((f) => !isSig(f));
    const sigs = files.filter(isSig);
    if (builds.length !== 1 || sigs.length > 1) {
      toast.danger(t("admin.update.upload_failed"), { description: t("admin.update.pick_files") });
      return;
    }
    busy.set("uploading");
    const before = status()?.last?.at;
    const ok = await attempt(async () => {
      const signature = sigs[0] ? await sigs[0].text() : undefined;
      status.set(await api.uploadUpdate(builds[0], signature));
      await waitForResult(before);
      return true;
    }, t("admin.update.upload_failed"));
    if (!ok) busy.set("");
  };

  const setUnsigned = async (on: boolean) => {
    const s = await attempt(() => api.updateConfig({ allow_unsigned: on }), t("admin.update.setting_failed"));
    if (s) status.set(s);
  };

  return (
    <Panel>
      <div class="flex flex-col gap-3">
        <div class="flex items-start justify-between gap-3">
          <div>
            <h2 class="font-semibold">{t("admin.update.title")}</h2>
            <p class="text-sm text-muted">{t("admin.update.intro", { version: status()?.version ?? "…" })}</p>
          </div>
          {() => {
            const l = status()?.last;
            return l ? (
              <Chip size="sm" variant="soft" color={STATE[l.state].color}>
                {t(STATE[l.state].key)}
              </Chip>
            ) : null;
          }}
        </div>
        {() => {
          const s = status();
          if (!s) return null;
          if (!s.helper_installed)
            return (
              <Alert status="warning">
                <Alert.Content>
                  <Alert.Title>{t("admin.update.setup_title")}</Alert.Title>
                  <Alert.Description>
                    {t("admin.update.setup_body")}
                    {/* i18n-ignore: shell command */}
                    <code class="mt-1 block" dir="ltr">sudo ./scripts/install.sh ./alfred</code>
                  </Alert.Description>
                </Alert.Content>
              </Alert>
            );
          return s.last ? <p class="text-xs text-muted">{t("admin.update.last", { when: relativeTime(s.last.at), message: hubText(s.last, "message") })}</p> : null;
        }}
        {() => {
          const s = status();
          if (!s?.release.configured) return null;
          const c = s.release.check;
          const a = c?.available;
          return (
            <div class="flex flex-col gap-2 rounded-xl border border-separator/60 p-3">
              <div class="flex flex-wrap items-center gap-2.5">
                <Icon icon={ShieldCheck} size={16} class={a ? "shrink-0 text-accent" : "shrink-0 text-muted"} />
                <span class="min-w-0 flex-1 text-sm">
                  {a ? (
                    <span class="font-medium">{t("admin.update.available", { version: a.version })}</span>
                  ) : c && !c.error ? (
                    <span>{t("admin.update.up_to_date", { when: relativeTime(c.at) })}</span>
                  ) : c?.error ? (
                    <span class="text-danger">{t("admin.update.last_check_failed", { error: hubText(c, "error") })}</span>
                  ) : (
                    <span class="text-muted">{t("admin.update.checks_daily")}</span>
                  )}
                </span>
                {a ? (
                  <Button size="sm" isDisabled={!s.helper_installed || !isOwner()} isPending={busy() === "downloading" || busy() === "restarting"} onPress={() => void installNow()}>
                    <Icon icon={Download} size={16} />
                    {busy() === "downloading"
                      ? t("admin.update.downloading")
                      : busy() === "restarting"
                        ? t("admin.update.installing")
                        : t("admin.update.update_to", { version: a.version })}
                  </Button>
                ) : (
                  <Button size="sm" variant="secondary" isPending={busy() === "checking"} isDisabled={busy() !== "" && busy() !== "checking"} onPress={() => void checkNow()}>
                    <Icon icon={RefreshCw} size={16} />
                    {t("admin.update.check_now")}
                  </Button>
                )}
              </div>
              {a?.notes ? <p class="whitespace-pre-line ps-[26px] text-xs leading-snug text-muted">{a.notes}</p> : null}
            </div>
          );
        }}
        {() =>
          isOwner() ? (
            <div class="flex flex-col gap-2">
              <input ref={input} type="file" multiple class="hidden" onChange={(e) => void pick((e.currentTarget as HTMLInputElement).files)} />
              <div class="flex flex-wrap items-center gap-3">
                <Button
                  variant="secondary"
                  isDisabled={!status()?.helper_installed || (busy() !== "" && busy() !== "uploading")}
                  isPending={busy() === "uploading"}
                  onPress={() => {
                    const el = input();
                    if (el) {
                      el.value = "";
                      el.click();
                    }
                  }}
                >
                  <Icon icon={Upload} size={16} />
                  {busy() === "uploading" ? t("admin.update.uploading") : t("admin.update.upload")}
                </Button>
                <span class="min-w-0 flex-1 text-xs text-muted">{t("admin.update.upload_hint")}</span>
              </div>
              <Switch
                isSelected={() => !!status()?.allow_unsigned}
                isDisabled={!status()}
                onChange={(on: boolean) => void setUnsigned(on)}
                label={t("admin.update.allow_unsigned")}
              />
              {() =>
                status()?.allow_unsigned ? (
                  <Alert status="warning">
                    <Alert.Content>
                      <Alert.Description>{t("admin.update.allow_unsigned_hint")}</Alert.Description>
                    </Alert.Content>
                  </Alert>
                ) : null
              }
            </div>
          ) : (
            <p class="text-xs text-muted">{t("admin.update.owner_only")}</p>
          )
        }
      </div>
    </Panel>
  );
}
