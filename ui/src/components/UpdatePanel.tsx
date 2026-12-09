// Settings → System: update the hub without SSH / sudo. One tap installs the newest signed release (checked
// against the release key before anything is staged); an uploaded build works too. The root update helper (set
// up once by scripts/install.sh) installs it, restarts the hub and rolls back if it does not come up.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { toast } from "@rivetjs/ui/toast";
import { Download, RefreshCw, ShieldCheck, Upload } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import type { UpdateStatus } from "../api/types.ts";
import { relativeTime } from "../lib/format.ts";
import { Panel } from "./common.tsx";

const STATE: Record<NonNullable<UpdateStatus["last"]>["state"], { label: string; color: "success" | "warning" | "danger" | "default" }> = {
  installing: { label: "Installing", color: "warning" },
  installed: { label: "Installed", color: "success" },
  unchanged: { label: "Already installed", color: "default" },
  rejected: { label: "Rejected", color: "danger" },
  rolled_back: { label: "Rolled back", color: "danger" },
  failed: { label: "Failed", color: "danger" },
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
          if (s.last.state === "installed") toast.success("Hub updated", { description: "Reloading…" });
          else toast.danger(`Update ${STATE[s.last.state].label.toLowerCase()}`, { description: s.last.message });
          busy.set("");
          if (s.last.state === "installed") setTimeout(() => location.reload(), 1200);
          return;
        }
      } catch {
        // Hub restarting.
      }
    }
    busy.set("");
    toast.danger("No answer from the update helper", { description: "Check Logs, or journalctl -t alfred-update on the device." });
  };

  const checkNow = async () => {
    busy.set("checking");
    try {
      const s = await api.checkUpdate();
      status.set(s);
      const c = s.release.check;
      if (c?.error) toast.danger("Could not check for updates", { description: c.error });
      else if (!c?.available) toast("Alfred is up to date", { description: `Version ${s.version}` });
    } catch (err) {
      toast.danger("Could not check for updates", { description: errorMessage(err) });
    }
    busy.set("");
  };

  const installNow = async () => {
    busy.set("downloading");
    const before = status()?.last?.at;
    try {
      status.set(await api.installUpdate());
      await waitForResult(before);
    } catch (err) {
      busy.set("");
      toast.danger("Update not installed", { description: errorMessage(err) });
    }
  };

  const pick = async (file: File | undefined) => {
    if (!file) return;
    busy.set("uploading");
    const before = status()?.last?.at;
    try {
      status.set(await api.uploadUpdate(file));
      await waitForResult(before);
    } catch (err) {
      busy.set("");
      toast.danger("Could not upload the build", { description: errorMessage(err) });
    }
  };

  return (
    <Panel>
      <div class="flex flex-col gap-3">
        <div class="flex items-start justify-between gap-3">
          <div>
            <h2 class="font-semibold">Update hub</h2>
            <p class="text-sm text-muted">
              Version {status()?.version ?? "…"}. Updates are checked against the Alfred release key before they install; a build that does not start is rolled back.
            </p>
          </div>
          {() => {
            const l = status()?.last;
            return l ? (
              <Chip size="sm" variant="soft" color={STATE[l.state].color}>
                {STATE[l.state].label}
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
                  <Alert.Title>One-time setup needed</Alert.Title>
                  <Alert.Description>
                    Run <code>sudo ./scripts/install.sh ./alfred</code> on the device once. After that, updates need no SSH or password.
                  </Alert.Description>
                </Alert.Content>
              </Alert>
            );
          return s.last ? (
            <p class="text-xs text-muted">
              Last update {relativeTime(s.last.at)}: {s.last.message}
            </p>
          ) : null;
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
                    <span class="font-medium">Alfred {a.version} is available</span>
                  ) : c && !c.error ? (
                    <span>Up to date · checked {relativeTime(c.at)}</span>
                  ) : c?.error ? (
                    <span class="text-danger">Last check failed: {c.error}</span>
                  ) : (
                    <span class="text-muted">Checks for signed releases once a day</span>
                  )}
                </span>
                {a ? (
                  <Button size="sm" isDisabled={!s.helper_installed} isPending={busy() === "downloading" || busy() === "restarting"} onPress={() => void installNow()}>
                    <Icon icon={Download} size={16} />
                    {busy() === "downloading" ? "Downloading…" : busy() === "restarting" ? "Installing…" : `Update to ${a.version}`}
                  </Button>
                ) : (
                  <Button size="sm" variant="secondary" isPending={busy() === "checking"} isDisabled={busy() !== "" && busy() !== "checking"} onPress={() => void checkNow()}>
                    <Icon icon={RefreshCw} size={16} />
                    Check now
                  </Button>
                )}
              </div>
              {a?.notes ? <p class="whitespace-pre-line pl-[26px] text-xs leading-snug text-muted">{a.notes}</p> : null}
            </div>
          );
        }}
        <div>
          <input ref={input} type="file" class="hidden" onChange={(e) => void pick((e.currentTarget as HTMLInputElement).files?.[0])} />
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
            {busy() === "uploading" ? "Uploading…" : "Upload build…"}
          </Button>
        </div>
      </div>
    </Panel>
  );
}
