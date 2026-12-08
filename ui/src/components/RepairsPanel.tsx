// Settings → System → Needs attention: hub-detected problems with a plain explanation and a one-tap fix.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { toast } from "@rivetjs/ui/toast";
import {
  CircleAlert,
  CircleCheck,
  Info,
  RefreshCw,
  TriangleAlert,
} from "lucide";
import { api, errorMessage } from "../api/client.ts";
import type { RepairIssue } from "../api/types.ts";
import { refreshRepairs, repairs } from "../lib/repairs.ts";
import { navigate } from "../router.ts";
import { Loading, Panel } from "./common.tsx";
import { openDevice, openEntity } from "./entityDialog.ts";
import { Tip } from "./Tip.tsx";

const ICON = {
  error: CircleAlert,
  warning: TriangleAlert,
  info: Info,
} as const;
const TONE = {
  error: "text-danger",
  warning: "text-warning",
  info: "text-muted",
} as const;

function IssueRow(props: { issue: RepairIssue }) {
  const busy = signal(false);
  const i = props.issue;
  const fix = async () => {
    const f = i.fix;
    if (!f) return;
    if (f.kind === "link") return navigate(f.href.replace(/^#/, ""));
    if (f.kind === "device") return openDevice(f.device_id);
    if (f.kind === "entity") return openEntity(f.entity_id);
    busy.set(true);
    try {
      const r = await api.fixRepair(i.id);
      repairs.set(r);
      if (r.resolved) toast.success("Connected");
      else
        toast.warning("Still can't connect", {
          description: "Alfred keeps retrying in the background.",
        });
    } catch (err) {
      toast.danger("Could not retry", { description: errorMessage(err) });
    }
    busy.set(false);
  };
  const ignore = async () => {
    try {
      repairs.set(await api.ignoreRepair(i.id));
    } catch (err) {
      toast.danger("Could not ignore", { description: errorMessage(err) });
    }
  };
  return (
    <li class="flex gap-3 py-3">
      <Icon
        icon={ICON[i.severity]}
        size={18}
        class={["mt-0.5 shrink-0", TONE[i.severity]]}
      />
      <div class="min-w-0 flex-1">
        <p class="text-sm font-medium">{i.title}</p>
        <p class="text-xs text-muted">{i.description}</p>
        <div class="mt-2 flex flex-wrap gap-2">
          {i.fix && (
            <Button
              size="sm"
              variant="secondary"
              isPending={busy()}
              onPress={fix}
            >
              {i.fix.label ??
                (i.fix.kind === "retry" ? "Try again now" : "Open")}
            </Button>
          )}
          <Button size="sm" variant="ghost" onPress={ignore}>
            Ignore
          </Button>
        </div>
      </div>
    </li>
  );
}

export function RepairsPanel() {
  clientEffect(() => {
    void refreshRepairs();
  });
  const showIgnored = async () => {
    try {
      repairs.set(await api.unignoreRepairs());
    } catch (err) {
      toast.danger("Could not show ignored issues", {
        description: errorMessage(err),
      });
    }
  };
  return (
    <Panel>
      <div class="mb-1 flex items-center justify-between gap-2">
        <h2 class="font-semibold">Needs attention</h2>
        <div class="flex items-center gap-1">
          {() => {
            const n = repairs()?.issues.length ?? 0;
            return n ? (
              <Chip
                size="sm"
                variant="soft"
                color={
                  repairs()!.issues.some((i) => i.severity === "error")
                    ? "danger"
                    : "warning"
                }
              >
                {String(n)}
              </Chip>
            ) : null;
          }}
          <Tip label="Check again">
            <Button
              isIconOnly
              size="sm"
              variant="ghost"
              aria-label="Check again"
              onPress={() => void refreshRepairs()}
            >
              <Icon icon={RefreshCw} size={14} />
            </Button>
          </Tip>
        </div>
      </div>
      {() => {
        const r = repairs();
        if (!r) return <Loading />;
        return (
          <>
            {r.issues.length ? (
              <ul class="flex flex-col divide-y divide-separator/70">
                <For
                  each={r.issues}
                  by={(i) => `${i.id}|${i.title}|${i.description}`}
                >
                  {(i) => <IssueRow issue={i()} />}
                </For>
              </ul>
            ) : (
              <p class="flex items-center gap-2 py-3 text-sm text-muted">
                <Icon icon={CircleCheck} size={16} class="text-success" />
                Everything looks healthy.
              </p>
            )}
            {r.ignored > 0 && (
              <Button
                size="sm"
                variant="ghost"
                class="mt-1"
                onPress={showIgnored}
              >
                {`Show ${r.ignored} ignored`}
              </Button>
            )}
          </>
        );
      }}
    </Panel>
  );
}
