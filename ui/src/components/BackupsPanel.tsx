// i18n: strict
// Settings → System → Backups: schedule + retention, encryption, off-device copy (folder / WebDAV), the stored
// archives (download, restore, delete), "Back up now" and uploading an archive from another device to restore it.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { For, ref } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Disclosure } from "@rivetjs/ui/disclosure";
import { Modal } from "@rivetjs/ui/modal";
import { Switch } from "@rivetjs/ui/switch";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import {
  ArchiveRestore,
  DatabaseBackup,
  Download,
  Lock,
  Trash2,
  Upload,
} from "lucide";
import { api, downloadBackup, errorMessage } from "../api/client.ts";
import { restartDone, type RestartWatch } from "../lib/hubRestart.ts";
import { attempt, isOwner } from "../api/store.ts";
import type {
  BackupConfigPatch,
  BackupInfo,
  BackupsOverview,
} from "../api/types.ts";
import {
  bytes,
  dateTime,
  formatCalendarDate,
  relativeTime,
} from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { FIELD, Panel, Loaded, useLoad } from "./common.tsx";
import { confirm } from "./confirm.tsx";
import { NumInput } from "./DateTimeInputs.tsx";
import { Pick } from "./Pick.tsx";
import { Tip } from "./Tip.tsx";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Weekday name for the hub's index (0 = Monday … 6 = Sunday) in the reader's language. */
function weekdayName(i: number): string {
  // 1 January 2024 was a Monday.
  return formatCalendarDate(new Date(2024, 0, 1 + i), { weekday: "long" });
}

/** An `HH:MM` wall-clock time in the reader's language ("03:30" → "3:30 AM" in en-US). */
function clock(hhmm: string): string {
  const m = /^(\d{1,2}):(\d{2})$/.exec(hhmm);
  return m
    ? formatCalendarDate(new Date(2024, 0, 1, Number(m[1]), Number(m[2])), {
        hour: "numeric",
        minute: "2-digit",
      })
    : hhmm;
}

export function BackupsPanel() {
  const loader = useLoad(() => api.backups(), { onLoad: (o) => seed(o) });
  const { data, reload: load } = loader;
  const busy = signal<"" | "saving" | "backing-up" | "uploading">("");
  const restoring = signal<BackupInfo | null>(null);
  const restoreOpen = signal(false);
  const restorePw = signal("");
  const restoreBusy = signal(false);
  const restoreError = signal("");
  const file = ref<HTMLInputElement>();

  // Form state (seeded from the hub on load).
  const enabled = signal(false);
  const every = signal("daily");
  const at = signal("03:30");
  const weekday = signal("6");
  const keep = signal<number | undefined>(7);
  const password = signal("");
  const clearPassword = signal(false);
  const copyTo = signal("");
  const davUrl = signal("");
  const davUser = signal("");
  const davPw = signal("");
  const davLocal = signal(false);

  const seed = (o: BackupsOverview) => {
    data.set(o);
    const c = o.config;
    enabled.set(c.enabled);
    every.set(c.every);
    at.set(c.at);
    weekday.set(String(c.weekday));
    keep.set(c.keep);
    password.set("");
    clearPassword.set(false);
    copyTo.set(c.copy_to ?? "");
    davUrl.set(c.webdav?.url ?? "");
    davUser.set(c.webdav?.username ?? "");
    davPw.set("");
    davLocal.set(!!c.webdav?.allow_local);
  };

  const save = async () => {
    const body: BackupConfigPatch = {
      enabled: enabled(),
      every: every() as "daily" | "weekly",
      at: at(),
      weekday: Number(weekday()),
      keep: keep() ?? 7,
      copy_to: copyTo().trim() || null,
      webdav: davUrl().trim()
        ? {
            url: davUrl().trim(),
            username: davUser().trim(),
            allow_local: davLocal(),
            ...(davPw() ? { password: davPw() } : {}),
          }
        : null,
    };
    if (password()) body.password = password();
    else if (clearPassword()) body.password = null;
    busy.set("saving");
    await attempt(
      async () => seed(await api.saveBackupConfig(body)),
      t("admin.backups.save_failed"),
      t("admin.backups.saved"),
    );
    busy.set("");
  };

  const backupNow = async () => {
    busy.set("backing-up");
    const ok = await attempt(async () => {
      const o = await api.createBackup();
      seed(o);
      if (o.status.warnings.length)
        toast.warning(t("admin.backups.created_hub_only"), {
          description: o.status.warnings.join("; "),
        });
      else
        toast.success(t("admin.backups.created"), {
          description: o.status.last_name ?? undefined,
        });
      return true;
    }, t("admin.backups.create_failed"));
    if (!ok) void load();
    busy.set("");
  };

  const upload = async (f: File | undefined) => {
    if (!f) return;
    busy.set("uploading");
    await attempt(async () => {
      seed(await api.uploadBackup(f));
      toast.success(t("admin.backups.uploaded"), {
        description: t("admin.backups.uploaded_hint"),
      });
    }, t("admin.backups.upload_failed"));
    busy.set("");
  };

  const remove = async (b: BackupInfo) => {
    const yes = await confirm({
      title: t("admin.backups.delete_q"),
      body: t("admin.backups.delete_body", { name: b.name }),
    });
    if (!yes) return;
    await attempt(
      async () => seed(await api.deleteBackup(b.name)),
      t("admin.backups.delete_failed"),
      t("admin.backups.deleted"),
    );
  };

  const startRestore = (b: BackupInfo) => {
    restorePw.set("");
    restoreError.set("");
    restoring.set(b);
    restoreOpen.set(true);
  };
  const doRestore = async () => {
    const b = restoring();
    if (!b) return;
    restoreBusy.set(true);
    restoreError.set("");
    const before = (await api.health().catch(() => null))?.boot_id;
    try {
      await api.restoreBackup(b.name, b.encrypted ? restorePw() : undefined);
    } catch (err) {
      restoreError.set(errorMessage(err));
      restoreBusy.set(false);
      return;
    }
    toast.info(t("admin.backups.restoring"), {
      description: t("admin.backups.restoring_hint"),
    });
    // Wait for the hub to actually go away (a failed request, or a new process by its uptime) and come back, then
    // reload into the restored state. The old process may keep answering for a while after the request.
    const watch: RestartWatch = { since: Date.now(), wentDown: false, boot: before };
    for (let i = 0; i < 90; i++) {
      await sleep(2000);
      const h = await api.health().catch(() => null);
      if (restartDone(watch, h, Date.now())) {
        location.reload();
        return;
      }
    }
    restoreBusy.set(false);
    restoreOpen.set(false);
    toast.danger(t("admin.backups.no_comeback"), {
      description: t("admin.backups.no_comeback_hint"),
    });
  };

  const scheduleSummary = computed(() => {
    const c = data()?.config;
    if (!c?.enabled) return t("common.state.off");
    return c.every === "weekly"
      ? t("admin.backups.schedule.weekly", {
          day: weekdayName(c.weekday),
          time: clock(c.at),
          n: c.keep,
        })
      : t("admin.backups.schedule.daily", { time: clock(c.at), n: c.keep });
  });
  const copySummary = computed(() => {
    const c = data()?.config;
    if (!c) return "";
    return [
      c.encrypted
        ? t("admin.backups.copy.encrypted")
        : t("admin.backups.copy.not_encrypted"),
      c.copy_to && t("admin.backups.copy.folder"),
      c.webdav && t("admin.backups.copy.webdav"),
    ]
      .filter(Boolean)
      .join(" · ");
  });

  const statusChip = () => {
    const s = data()?.status;
    if (!s) return null;
    if (s.last_error && (!s.last_ok || (s.last_attempt ?? "") > s.last_ok))
      return (
        <Chip size="sm" variant="soft" color="danger">
          {t("admin.backups.chip.failed")}
        </Chip>
      );
    if (s.warnings.length)
      return (
        <Chip size="sm" variant="soft" color="warning">
          {t("admin.backups.chip.not_copied")}
        </Chip>
      );
    return s.last_ok ? (
      <Chip size="sm" variant="soft" color="success">
        {t("admin.backups.chip.backed_up", { when: relativeTime(s.last_ok) })}
      </Chip>
    ) : (
      <Chip size="sm" variant="soft" color="warning">
        {t("admin.backups.chip.none")}
      </Chip>
    );
  };

  return (
    <Panel>
      <div class="flex flex-col gap-4">
        <div class="flex items-start justify-between gap-3">
          <div>
            <h2 class="font-semibold">{t("admin.backups.title")}</h2>
            <p class="text-sm text-muted">{t("admin.backups.intro")}</p>
          </div>
          {statusChip}
        </div>
        <Loaded of={loader}>
          {() => (
            <>
              {() => {
                const s = data()!.status;
                const failed =
                  s.last_error &&
                  (!s.last_ok || (s.last_attempt ?? "") > s.last_ok);
                return failed || s.warnings.length ? (
                  <Alert status={failed ? "danger" : "warning"}>
                    <Alert.Content>
                      <Alert.Title>
                        {failed
                          ? t("admin.backups.alert.failed")
                          : t("admin.backups.alert.hub_only")}
                      </Alert.Title>
                      <Alert.Description>
                        {failed ? s.last_error : s.warnings.join("; ")}
                        {s.retry_at
                          ? ` ${t("admin.backups.alert.retrying", { when: relativeTime(s.retry_at) })}`
                          : ""}
                      </Alert.Description>
                    </Alert.Content>
                  </Alert>
                ) : null;
              }}
              <div class="flex flex-col gap-3">
                <Switch isSelected={enabled} label={t("admin.backups.auto")} />
                {() =>
                  enabled() && (
                    <div class="grid gap-3 sm:grid-cols-2">
                      <Pick
                        label={t("admin.backups.how_often")}
                        items={[
                          {
                            value: "daily",
                            label: t("admin.backups.every_day"),
                          },
                          {
                            value: "weekly",
                            label: t("admin.backups.every_week"),
                          },
                        ]}
                        value={every}
                      />
                      {() =>
                        every() === "weekly" && (
                          <Pick
                            label={t("admin.backups.day")}
                            items={[0, 1, 2, 3, 4, 5, 6].map((i) => ({
                              value: String(i),
                              label: weekdayName(i),
                            }))}
                            value={weekday}
                          />
                        )
                      }
                      <TextField
                        variant={FIELD}
                        label={t("admin.backups.time")}
                        type="time"
                        value={at}
                        description={t("admin.backups.time_hint")}
                      />
                    </div>
                  )
                }
                <div class="flex flex-col gap-1">
                  <label class="text-sm font-medium" for="backup-keep">
                    {t("admin.backups.keep")}
                  </label>
                  <div class="flex items-center gap-2">
                    <NumInput
                      id="backup-keep"
                      class="w-28"
                      value={keep}
                      onChange={(v) => keep.set(v ?? undefined)}
                      min={1}
                      max={100}
                    />
                    <span class="text-sm text-muted">
                      {t("admin.backups.keep_hint")}
                    </span>
                  </div>
                </div>
              </div>
              <Disclosure class="rounded-xl border border-separator/70 bg-surface px-4">
                <Disclosure.Heading>
                  <Button
                    slot="trigger"
                    variant="ghost"
                    class="-mx-2 w-[calc(100%+1rem)] justify-between font-normal"
                  >
                    <span class="flex flex-col items-start text-start">
                      <span class="font-medium">
                        {t("admin.backups.offsite")}
                      </span>
                      <span class="text-xs text-muted">{copySummary()}</span>
                    </span>
                    <Disclosure.Indicator />
                  </Button>
                </Disclosure.Heading>
                <Disclosure.Content>
                  <Disclosure.Body class="flex flex-col gap-4 pb-4 pt-1">
                    <div class="flex flex-col gap-2">
                      <TextField
                        variant={FIELD}
                        label={t("admin.backups.password")}
                        type="password"
                        autoComplete="new-password"
                        value={password}
                        placeholder={
                          data()!.config.encrypted
                            ? t("admin.backups.password_set")
                            : t("admin.backups.password_none")
                        }
                        description={t("admin.backups.password_hint")}
                      />
                      {() =>
                        data()!.config.encrypted &&
                        !password() && (
                          <Switch
                            isSelected={clearPassword}
                            label={t("admin.backups.stop_encrypting")}
                          />
                        )
                      }
                    </div>
                    <TextField
                      variant={FIELD}
                      label={t("admin.backups.copy_to")}
                      value={copyTo}
                      placeholder="/mnt/nas/alfred"
                      description={t("admin.backups.copy_to_hint")}
                    />
                    <div class="grid gap-3 sm:grid-cols-3">
                      <TextField
                        variant={FIELD}
                        class="sm:col-span-3"
                        label={t("admin.backups.webdav_url")}
                        value={davUrl}
                        placeholder="https://nas.local/remote.php/dav/files/me/alfred/"
                      />
                      <TextField
                        variant={FIELD}
                        label={t("admin.backups.username")}
                        value={davUser}
                        autoComplete="off"
                      />
                      <TextField
                        variant={FIELD}
                        class="sm:col-span-2"
                        label={t("admin.backups.webdav_password")}
                        type="password"
                        autoComplete="new-password"
                        value={davPw}
                        placeholder={
                          data()!.config.webdav?.has_password
                            ? t("admin.backups.password_set")
                            : ""
                        }
                      />
                      <div class="flex flex-col gap-1 sm:col-span-3">
                        <Switch isSelected={davLocal} label={t("admin.backups.webdav_allow_local")} />
                        <p class="text-xs text-muted">{t("admin.backups.webdav_allow_local_hint")}</p>
                      </div>
                    </div>
                  </Disclosure.Body>
                </Disclosure.Content>
              </Disclosure>
              {() =>
                !isOwner() && (
                  <p class="text-xs text-muted">
                    {t("admin.backups.owner_only")}
                  </p>
                )
              }
              <div class="flex flex-wrap items-center gap-2">
                {() =>
                  isOwner() && (
                    <Button
                      variant="primary"
                      isPending={busy() === "saving"}
                      onPress={save}
                    >
                      {t("common.action.save")}
                    </Button>
                  )
                }
                <span class="text-xs text-muted">
                  {() => {
                    const c = data()!.config;
                    return c.next
                      ? t("admin.backups.schedule.next", {
                          summary: scheduleSummary(),
                          when: dateTime(c.next),
                        })
                      : scheduleSummary();
                  }}
                </span>
              </div>
              <div class="flex flex-col gap-2 border-t border-separator pt-4">
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <h3 class="text-sm font-medium">
                    {t("admin.backups.on_hub")}
                  </h3>
                  <div class="flex gap-2">
                    <input
                      ref={file}
                      type="file"
                      accept=".gz,.enc"
                      class="hidden"
                      onChange={(e) =>
                        void upload(
                          (e.currentTarget as HTMLInputElement).files?.[0],
                        )
                      }
                    />
                    <Button
                      size="sm"
                      variant="ghost"
                      class={isOwner() ? "" : "hidden"}
                      isPending={busy() === "uploading"}
                      onPress={() => {
                        const el = file();
                        if (el) {
                          el.value = "";
                          el.click();
                        }
                      }}
                    >
                      <Icon icon={Upload} size={14} />
                      {t("admin.backups.upload")}
                    </Button>
                    <Button
                      size="sm"
                      variant="secondary"
                      isPending={busy() === "backing-up"}
                      onPress={backupNow}
                    >
                      <Icon icon={DatabaseBackup} size={14} />
                      {t("admin.backups.now")}
                    </Button>
                  </div>
                </div>
                {() =>
                  !data()!.backups.length ? (
                    <p class="py-4 text-center text-sm text-muted">
                      {t("admin.backups.empty")}
                    </p>
                  ) : (
                    <ul class="flex flex-col divide-y divide-separator/70">
                      <For each={data()!.backups} by={(b) => b.name}>
                        {(item) => {
                          const b = item();
                          return (
                            <li class="flex items-center gap-3 py-2">
                              <div class="min-w-0 flex-1">
                                <div class="flex items-center gap-1.5 text-sm">
                                  <span class="truncate">
                                    {b.created ? dateTime(b.created) : b.name}
                                  </span>
                                  {b.encrypted && (
                                    <Tip label={t("admin.backups.encrypted")}>
                                      <span
                                        class="text-muted"
                                        aria-label={t(
                                          "admin.backups.encrypted",
                                        )}
                                      >
                                        <Icon icon={Lock} size={12} />
                                      </span>
                                    </Tip>
                                  )}
                                </div>
                                <div class="truncate text-xs text-muted">
                                  {bytes(b.size_bytes)} ·{" "}
                                  <span dir="ltr">{b.name}</span>
                                </div>
                              </div>
                              {isOwner() && (
                                <>
                                  <Tip label={t("admin.backups.download")}>
                                    <Button
                                      isIconOnly
                                      size="sm"
                                      variant="ghost"
                                      aria-label={t(
                                        "admin.backups.download_named",
                                        { name: b.name },
                                      )}
                                      onPress={() =>
                                        attempt(
                                          () => downloadBackup(b.name),
                                          t("admin.backups.download_failed"),
                                        )
                                      }
                                    >
                                      <Icon icon={Download} size={14} />
                                    </Button>
                                  </Tip>
                                  <Tip label={t("admin.backups.restore")}>
                                    <Button
                                      isIconOnly
                                      size="sm"
                                      variant="ghost"
                                      aria-label={t(
                                        "admin.backups.restore_named",
                                        { name: b.name },
                                      )}
                                      onPress={() => startRestore(b)}
                                    >
                                      <Icon icon={ArchiveRestore} size={14} />
                                    </Button>
                                  </Tip>
                                </>
                              )}
                              <Tip label={t("common.action.delete")}>
                                <Button
                                  isIconOnly
                                  size="sm"
                                  variant="ghost"
                                  aria-label={t("admin.backups.delete_named", {
                                    name: b.name,
                                  })}
                                  onPress={() => remove(b)}
                                >
                                  <Icon icon={Trash2} size={14} />
                                </Button>
                              </Tip>
                            </li>
                          );
                        }}
                      </For>
                    </ul>
                  )
                }
              </div>
            </>
          )}
        </Loaded>
      </div>
      <Modal.Content
        isOpen={restoreOpen}
        size="sm"
        isDismissable={!restoreBusy()}
      >
        <Modal.Header>
          <Modal.Heading>{t("admin.backups.restore_q")}</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-3">
          <p class="text-sm">
            {() => {
              const b = restoring();
              return b
                ? t("admin.backups.restore_body", {
                    when: b.created ? dateTime(b.created) : b.name,
                  })
                : "";
            }}
          </p>
          {() =>
            restoring()?.encrypted && (
              <TextField
                variant={FIELD}
                label={t("admin.backups.password")}
                type="password"
                value={restorePw}
                autoComplete="off"
                isRequired
              />
            )
          }
          {() =>
            restoreError() && (
              <Alert status="danger">
                <Alert.Content>
                  <Alert.Title>{t("admin.backups.restore_failed")}</Alert.Title>
                  <Alert.Description>{restoreError()}</Alert.Description>
                </Alert.Content>
              </Alert>
            )
          }
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary" isDisabled={restoreBusy()}>
            {t("common.action.cancel")}
          </Button>
          <Button
            variant="danger"
            isPending={restoreBusy()}
            isDisabled={restoring()?.encrypted && !restorePw()}
            onPress={doRestore}
          >
            {t("admin.backups.restore_submit")}
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </Panel>
  );
}
