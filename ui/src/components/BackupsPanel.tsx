// Settings → System → Backups: schedule + retention, encryption, off-device copy (folder / WebDAV), the stored
// archives (download, restore, delete), "Back up now" and uploading an archive from another device to restore it.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For, ref } from "@rivetjs/runtime/dom";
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
import { attempt } from "../api/store.ts";
import type {
  BackupConfigPatch,
  BackupInfo,
  BackupsOverview,
} from "../api/types.ts";
import { bytes, dateTime, relativeTime } from "../lib/format.ts";
import { FIELD, LoadError, Loading, Panel } from "./common.tsx";
import { confirm } from "./confirm.tsx";
import { NumInput } from "./DateTimeInputs.tsx";
import { Pick } from "./Pick.tsx";
import { Tip } from "./Tip.tsx";

const WEEKDAYS = [
  "Monday",
  "Tuesday",
  "Wednesday",
  "Thursday",
  "Friday",
  "Saturday",
  "Sunday",
];
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

export function BackupsPanel() {
  const data = signal<BackupsOverview | null>(null);
  const error = signal("");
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
  };
  const load = async () => {
    error.set("");
    try {
      seed(await api.backups());
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load();
  });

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
            ...(davPw() ? { password: davPw() } : {}),
          }
        : null,
    };
    if (password()) body.password = password();
    else if (clearPassword()) body.password = null;
    busy.set("saving");
    try {
      seed(await api.saveBackupConfig(body));
      toast.success("Backup settings saved");
    } catch (err) {
      toast.danger("Could not save backup settings", {
        description: errorMessage(err),
      });
    }
    busy.set("");
  };

  const backupNow = async () => {
    busy.set("backing-up");
    try {
      const o = await api.createBackup();
      seed(o);
      if (o.status.warnings.length)
        toast.warning("Backup saved on the hub only", {
          description: o.status.warnings.join("; "),
        });
      else
        toast.success("Backup created", {
          description: o.status.last_name ?? undefined,
        });
    } catch (err) {
      toast.danger("Backup failed", { description: errorMessage(err) });
      void load();
    }
    busy.set("");
  };

  const upload = async (f: File | undefined) => {
    if (!f) return;
    busy.set("uploading");
    try {
      const o = await api.uploadBackup(f);
      seed(o);
      toast.success("Backup uploaded", {
        description: "Restore it from the list.",
      });
    } catch (err) {
      toast.danger("Could not upload the backup", {
        description: errorMessage(err),
      });
    }
    busy.set("");
  };

  const remove = async (b: BackupInfo) => {
    const yes = await confirm({
      title: "Delete this backup?",
      body: `${b.name} is removed from the hub. Copies on a folder or WebDAV stay.`,
      confirmLabel: "Delete",
      danger: true,
    });
    if (!yes) return;
    await attempt(
      async () => seed(await api.deleteBackup(b.name)),
      "Could not delete",
      "Backup deleted",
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
    try {
      await api.restoreBackup(b.name, b.encrypted ? restorePw() : undefined);
    } catch (err) {
      restoreError.set(errorMessage(err));
      restoreBusy.set(false);
      return;
    }
    toast.info("Restoring…", {
      description: "The hub restarts with the backup.",
    });
    // Wait for the hub to go away and come back, then reload into the restored state.
    for (let i = 0; i < 60; i++) {
      await sleep(2000);
      try {
        await api.system();
        if (i > 0) {
          location.reload();
          return;
        }
      } catch {
        // Restarting.
      }
    }
    restoreBusy.set(false);
    restoreOpen.set(false);
    toast.danger("The hub did not come back", {
      description:
        "Check the device; the previous database is kept as alfred.redb.pre-restore.",
    });
  };

  const scheduleSummary = computed(() => {
    const c = data()?.config;
    if (!c?.enabled) return "Off";
    const when =
      c.every === "weekly"
        ? `Weekly on ${WEEKDAYS[c.weekday]} at ${c.at}`
        : `Daily at ${c.at}`;
    return `${when} · keeps ${c.keep}`;
  });
  const copySummary = computed(() => {
    const c = data()?.config;
    if (!c) return "";
    return [
      c.encrypted ? "encrypted" : "not encrypted",
      c.copy_to && "copied to folder",
      c.webdav && "uploaded to WebDAV",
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
          Last backup failed
        </Chip>
      );
    if (s.warnings.length)
      return (
        <Chip size="sm" variant="soft" color="warning">
          Not copied off-device
        </Chip>
      );
    return s.last_ok ? (
      <Chip size="sm" variant="soft" color="success">
        {`Backed up ${relativeTime(s.last_ok)}`}
      </Chip>
    ) : (
      <Chip size="sm" variant="soft" color="warning">
        No backup yet
      </Chip>
    );
  };

  return (
    <Panel>
      <div class="flex flex-col gap-4">
        <div class="flex items-start justify-between gap-3">
          <div>
            <h2 class="font-semibold">Backups</h2>
            <p class="text-sm text-muted">
              Database, settings and config files in one archive. Restore brings
              the hub back to that moment.
            </p>
          </div>
          {statusChip}
        </div>
        {() =>
          error() ? (
            <LoadError message={error()} onRetry={load} />
          ) : !data() ? (
            <Loading />
          ) : (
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
                          ? "The last backup failed"
                          : "The last backup stayed on the hub"}
                      </Alert.Title>
                      <Alert.Description>
                        {failed ? s.last_error : s.warnings.join("; ")}
                        {s.retry_at
                          ? ` Retrying ${relativeTime(s.retry_at)}.`
                          : ""}
                      </Alert.Description>
                    </Alert.Content>
                  </Alert>
                ) : null;
              }}
              <div class="flex flex-col gap-3">
                <Switch isSelected={enabled} label="Back up automatically" />
                {() =>
                  enabled() && (
                    <div class="grid gap-3 sm:grid-cols-2">
                      <Pick
                        label="How often"
                        items={[
                          { value: "daily", label: "Every day" },
                          { value: "weekly", label: "Every week" },
                        ]}
                        value={every}
                      />
                      {() =>
                        every() === "weekly" && (
                          <Pick
                            label="Day"
                            items={WEEKDAYS.map((d, i) => ({
                              value: String(i),
                              label: d,
                            }))}
                            value={weekday}
                          />
                        )
                      }
                      <TextField
                        variant={FIELD}
                        label="Time"
                        type="time"
                        value={at}
                        description="Hub's local time; a backup missed while the hub was off runs when it starts."
                      />
                    </div>
                  )
                }
                <div class="flex flex-col gap-1">
                  <label class="text-sm font-medium" for="backup-keep">
                    Keep the newest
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
                      backups (older ones are deleted, also on copy targets)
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
                    <span class="flex flex-col items-start text-left">
                      <span class="font-medium">
                        Encryption and off-device copy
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
                        label="Encryption password"
                        type="password"
                        autoComplete="new-password"
                        value={password}
                        placeholder={
                          data()!.config.encrypted
                            ? "Set — leave empty to keep it"
                            : "Leave empty for no encryption"
                        }
                        description="New backups are encrypted with it. Without it they cannot be restored — store it in a password manager."
                      />
                      {() =>
                        data()!.config.encrypted &&
                        !password() && (
                          <Switch
                            isSelected={clearPassword}
                            label="Stop encrypting new backups"
                          />
                        )
                      }
                    </div>
                    <TextField
                      variant={FIELD}
                      label="Copy to folder"
                      value={copyTo}
                      placeholder="/mnt/nas/alfred"
                      description="An absolute folder on the hub, e.g. a mounted NAS share or USB stick."
                    />
                    <div class="grid gap-3 sm:grid-cols-3">
                      <TextField
                        variant={FIELD}
                        class="sm:col-span-3"
                        label="WebDAV folder URL"
                        value={davUrl}
                        placeholder="https://nas.local/remote.php/dav/files/me/alfred/"
                      />
                      <TextField
                        variant={FIELD}
                        label="Username"
                        value={davUser}
                        autoComplete="off"
                      />
                      <TextField
                        variant={FIELD}
                        class="sm:col-span-2"
                        label="Password"
                        type="password"
                        autoComplete="new-password"
                        value={davPw}
                        placeholder={
                          data()!.config.webdav?.has_password
                            ? "Set — leave empty to keep it"
                            : ""
                        }
                      />
                    </div>
                  </Disclosure.Body>
                </Disclosure.Content>
              </Disclosure>
              <div class="flex flex-wrap items-center gap-2">
                <Button
                  variant="primary"
                  isPending={busy() === "saving"}
                  onPress={save}
                >
                  Save
                </Button>
                <span class="text-xs text-muted">
                  {() => {
                    const c = data()!.config;
                    return c.next
                      ? `${scheduleSummary()} · next ${dateTime(c.next)}`
                      : scheduleSummary();
                  }}
                </span>
              </div>
              <div class="flex flex-col gap-2 border-t border-separator pt-4">
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <h3 class="text-sm font-medium">On this hub</h3>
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
                      Upload…
                    </Button>
                    <Button
                      size="sm"
                      variant="secondary"
                      isPending={busy() === "backing-up"}
                      onPress={backupNow}
                    >
                      <Icon icon={DatabaseBackup} size={14} />
                      Back up now
                    </Button>
                  </div>
                </div>
                {() =>
                  !data()!.backups.length ? (
                    <p class="py-4 text-center text-sm text-muted">
                      No backups yet.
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
                                    <Tip label="Encrypted">
                                      <span
                                        class="text-muted"
                                        aria-label="Encrypted"
                                      >
                                        <Icon icon={Lock} size={12} />
                                      </span>
                                    </Tip>
                                  )}
                                </div>
                                <div class="truncate text-xs text-muted">
                                  {bytes(b.size_bytes)} · {b.name}
                                </div>
                              </div>
                              <Tip label="Download">
                                <Button
                                  isIconOnly
                                  size="sm"
                                  variant="ghost"
                                  aria-label={`Download ${b.name}`}
                                  onPress={() =>
                                    attempt(
                                      () => downloadBackup(b.name),
                                      "Download failed",
                                    )
                                  }
                                >
                                  <Icon icon={Download} size={14} />
                                </Button>
                              </Tip>
                              <Tip label="Restore">
                                <Button
                                  isIconOnly
                                  size="sm"
                                  variant="ghost"
                                  aria-label={`Restore ${b.name}`}
                                  onPress={() => startRestore(b)}
                                >
                                  <Icon icon={ArchiveRestore} size={14} />
                                </Button>
                              </Tip>
                              <Tip label="Delete">
                                <Button
                                  isIconOnly
                                  size="sm"
                                  variant="ghost"
                                  aria-label={`Delete ${b.name}`}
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
          )
        }
      </div>
      <Modal.Content
        isOpen={restoreOpen}
        size="sm"
        isDismissable={!restoreBusy()}
      >
        <Modal.Header>
          <Modal.Heading>Restore this backup?</Modal.Heading>
        </Modal.Header>
        <Modal.Body class="flex flex-col gap-3">
          <p class="text-sm">
            {() => {
              const b = restoring();
              return b
                ? `The hub restarts and everything goes back to ${b.created ? dateTime(b.created) : b.name}. Changes made since then are lost; the current database is kept as alfred.redb.pre-restore.`
                : "";
            }}
          </p>
          {() =>
            restoring()?.encrypted && (
              <TextField
                variant={FIELD}
                label="Encryption password"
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
                  <Alert.Title>Could not restore</Alert.Title>
                    <Alert.Description>{restoreError()}</Alert.Description>
                </Alert.Content>
              </Alert>
            )
          }
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary" isDisabled={restoreBusy()}>
            Cancel
          </Button>
          <Button
            variant="danger"
            isPending={restoreBusy()}
            isDisabled={restoring()?.encrypted && !restorePw()}
            onPress={doRestore}
          >
            Restore and restart
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </Panel>
  );
}
