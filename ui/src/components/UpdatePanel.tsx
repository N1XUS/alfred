// Settings → System: install a new hub build without SSH / sudo. The hub stages the uploaded binary; the root update
// helper (set up once by scripts/install.sh) installs it, restarts the hub and rolls back if it does not come up.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, ref } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { toast } from "@rivetjs/ui/toast";
import { Upload } from "lucide";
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
  const busy = signal<"" | "uploading" | "restarting">("");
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
              Upload a new Alfred build for this device. It is checked, installed and the hub restarts; a build that does not start is rolled back.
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
        <div>
          <input ref={input} type="file" class="hidden" onChange={(e) => void pick((e.currentTarget as HTMLInputElement).files?.[0])} />
          <Button
            variant="secondary"
            isDisabled={!status()?.helper_installed}
            isPending={busy() !== ""}
            onPress={() => {
              const el = input();
              if (el) {
                el.value = "";
                el.click();
              }
            }}
          >
            <Icon icon={Upload} size={16} />
            {busy() === "uploading" ? "Uploading…" : busy() === "restarting" ? "Installing…" : "Upload build…"}
          </Button>
        </div>
      </div>
    </Panel>
  );
}
