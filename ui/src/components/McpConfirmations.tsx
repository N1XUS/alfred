// App-wide security prompt for pending agent confirmations (sensitive MCP / assistant actions waiting for a human).
// A floating glass card with the newest request (+N more stacked behind), a countdown bar and Approve / Deny.
// Push-driven: loads on mount / socket (re)connect and re-fetches on the `mcp_confirmation_created` /
// `mcp_confirmation_resolved` bus events (slow poll only while the socket is down); hidden when empty.
// Placement: bottom-right on desktop, full-width above the chat composer on small screens. Hosts can move it
// without editing this file via the `placement` prop or the `--mcp-approvals-bottom` CSS variable
// (default clears a bottom composer); the wrapper carries `data-mcp-approvals` as a styling hook.
// Portalled to <body> above modal overlays on purpose (a security prompt must stay reachable); `data-rv-top-layer`
// keeps an open modal from treating clicks on it as outside clicks and from aria-hiding / focus-trapping it away.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, Portal, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { Check, ShieldAlert, X } from "lucide";
import { errorMessage } from "../api/client.ts";
import { mcpApi, type McpConfirmation } from "../api/mcp.ts";
import { connection, subscribeEvents } from "../api/ws.ts";

/** Fallback poll while the websocket is not connected. */
const OFFLINE_POLL_MS = 15000;
const EVENTS = ["mcp_confirmation_created", "mcp_confirmation_resolved"] as const;

export type ApprovalPlacement = "auto" | "top" | "bottom-right" | "bottom";

const PLACEMENT: Record<ApprovalPlacement, string> = {
  // Mobile: above the composer; desktop: bottom-right corner.
  auto: "inset-x-3 bottom-[var(--mcp-approvals-bottom,calc(env(safe-area-inset-bottom)+5.5rem))] sm:inset-x-auto sm:right-5 sm:bottom-5 sm:w-[24rem]",
  top: "left-1/2 top-3 w-[min(24rem,calc(100vw-1.5rem))] -translate-x-1/2 sm:top-5",
  "bottom-right": "right-3 bottom-[var(--mcp-approvals-bottom,1.25rem)] w-[min(24rem,calc(100vw-1.5rem))] sm:right-5",
  bottom: "left-1/2 bottom-[var(--mcp-approvals-bottom,calc(env(safe-area-inset-bottom)+5.5rem))] w-[min(24rem,calc(100vw-1.5rem))] -translate-x-1/2",
};

const pending = signal<McpConfirmation[]>([]);
/** Ids being approved / denied (hidden right away, restored on failure). */
const settling = signal<string[]>([]);
const clock = signal(0);

/** Pending, not settling, not expired; newest first. */
const visible = computed(() => {
  const busy = settling();
  const t = clock();
  return pending()
    .filter((c) => !busy.includes(c.id) && (t === 0 || Date.parse(c.expires_at) > t))
    .sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at));
});
const top = computed(() => visible()[0] ?? null);
/** Re-create the card only when a different request comes to the front (not on every poll). */
const topId = computed(() => top()?.id ?? null);
const NONE: McpConfirmation = { id: "", created_at: "", expires_at: "", source: "", user: null, token_name: null, client: null, tool: "", summary: "", args: {} };
const more = computed(() => Math.max(0, visible().length - 1));

/** Re-fetch the pending list (also called by chat chips after they approve / deny). */
export async function refreshConfirmations(): Promise<void> {
  try {
    pending.set(await mcpApi.confirmations());
  } catch {
    /* keep the last list; a 401 is handled by the client */
  }
}

/** True while `id` is being approved / denied from anywhere in the app. */
export function isSettling(id: string): boolean {
  return settling().includes(id);
}

/** Approve or deny a confirmation (sheet and chat chips share this); resolves to true when the hub accepted it. */
export async function decideConfirmation(c: { id: string; summary: string }, approve: boolean): Promise<boolean> {
  if (settling().includes(c.id)) return false;
  settling.update((l) => [...l, c.id]);
  try {
    if (approve) {
      const r = await mcpApi.approve(c.id);
      if (r.ok) toast.success("Approved", { description: c.summary });
      else toast.danger("Action failed", { description: r.error ?? c.summary, timeout: 7000 });
    } else {
      await mcpApi.deny(c.id);
      toast("Denied", { description: c.summary });
    }
    pending.update((l) => l.filter((x) => x.id !== c.id));
    return true;
  } catch (err) {
    toast.danger(approve ? "Could not approve" : "Could not deny", { description: errorMessage(err), timeout: 7000 });
    return false;
  } finally {
    settling.update((l) => l.filter((id) => id !== c.id));
    void refreshConfirmations();
  }
}

function who(c: McpConfirmation): string {
  return [c.client ?? c.token_name ?? c.source, c.user].filter(Boolean).join(" · ");
}

function secondsLeft(c: McpConfirmation, t: number): number {
  return Math.max(0, Math.round((Date.parse(c.expires_at) - t) / 1000));
}

function countdown(s: number): string {
  return s >= 60 ? `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}` : `${s}s`;
}

/** Fraction of the approval window left (1 → 0). */
function remaining(c: McpConfirmation, t: number): number {
  const total = Date.parse(c.expires_at) - Date.parse(c.created_at);
  if (!(total > 0) || !t) return 1;
  return Math.min(1, Math.max(0, (Date.parse(c.expires_at) - t) / total));
}

const GLASS = "rounded-2xl border border-white/30 bg-surface/75 shadow-[0_12px_40px_-12px_rgb(0_0_0/0.35)] ring-1 ring-black/5 backdrop-blur-xl backdrop-saturate-150 dark:border-white/10";

function Card(props: { c: McpConfirmation }) {
  return (
    <div class={["relative overflow-hidden", GLASS]} role="alertdialog" aria-label="Agent request waiting for approval" aria-describedby="mcp-confirm-summary">
      <div class="flex items-start gap-3 p-3.5 pb-3">
        <span class="grid size-9 shrink-0 place-items-center rounded-xl bg-warning/15 text-warning">
          <Icon icon={ShieldAlert} size={18} />
        </span>
        <div class="min-w-0 flex-1">
          <p class="text-[11px] font-medium uppercase tracking-wide text-muted">Approval needed</p>
          <p id="mcp-confirm-summary" class="text-sm font-semibold leading-snug">
            {props.c.summary}
          </p>
          <p class="mt-0.5 truncate text-xs text-muted">
            <span class="font-mono">{props.c.tool}</span>
            {who(props.c) ? ` · ${who(props.c)}` : ""}
          </p>
        </div>
        <span class="shrink-0 pt-0.5 text-xs font-medium tabular-nums text-muted" aria-label="Time left">
          {clock() ? countdown(secondsLeft(props.c, clock())) : ""}
        </span>
      </div>
      <div class="flex items-center gap-2 px-3.5 pb-3.5">
        {more() > 0 && (
          <span class="rounded-full bg-default/60 px-2 py-0.5 text-xs font-medium text-muted" aria-label={`${more()} more waiting`}>
            +{more()} more
          </span>
        )}
        <div class="flex-1" />
        <Button size="sm" variant="tertiary" isDisabled={isSettling(props.c.id)} onPress={() => void decideConfirmation(props.c, false)}>
          <Icon icon={X} size={14} />
          Deny
        </Button>
        <Button size="sm" variant="primary" isPending={isSettling(props.c.id)} onPress={() => void decideConfirmation(props.c, true)}>
          <Icon icon={Check} size={14} />
          Approve
        </Button>
      </div>
      <div class="absolute inset-x-0 bottom-0 h-0.5 bg-warning/15" aria-hidden="true">
        <div
          class="h-full origin-left bg-warning transition-transform duration-1000 ease-linear"
          style={{ transform: `scaleX(${remaining(props.c, clock())})` }}
        />
      </div>
    </div>
  );
}

export function McpConfirmations(props: { placement?: ApprovalPlacement; class?: string }) {
  // Slow fallback poll only while the socket is down.
  clientEffect(() => {
    if (connection() === "connected") return;
    void refreshConfirmations();
    const id = setInterval(() => void refreshConfirmations(), OFFLINE_POLL_MS);
    return () => clearInterval(id);
  });
  // Countdown tick, only while something is pending.
  clientEffect(() => {
    if (!pending().length) return;
    clock.set(Date.now());
    const id = setInterval(() => clock.set(Date.now()), 1000);
    return () => clearInterval(id);
  });
  // Push refresh: fetch and (re)subscribe whenever the socket is (re)connected.
  clientEffect(() => {
    if (connection() !== "connected") return;
    void refreshConfirmations();
    const offs = EVENTS.map((e) => subscribeEvents(e, () => void refreshConfirmations()));
    return () => offs.forEach((off) => off());
  });
  const placement = () => PLACEMENT[props.placement ?? "auto"];
  const below = () => (props.placement ?? "auto") === "top";

  return (
    <Show when={top() !== null}>
      {() => (
        <Portal>
          <div
            class={["fixed z-[calc(var(--z-index-toast)+1)]", placement(), props.class]}
            data-rv-top-layer=""
            data-mcp-approvals=""
            role="region"
            aria-label="Agent requests"
            aria-live="assertive"
          >
            {/* Stack hint: translucent sheets peeking out behind the card (below it at the top, above it at the bottom). */}
            {more() > 1 && <div class={["absolute inset-x-6 h-8", below() ? "-bottom-3" : "-top-3", GLASS, "bg-surface/40"]} aria-hidden="true" />}
            {more() > 0 && <div class={["absolute inset-x-3 h-8", below() ? "-bottom-1.5" : "-top-1.5", GLASS, "bg-surface/55"]} aria-hidden="true" />}
            {() => (topId() ? untrack(() => <Card c={top() ?? NONE} />) : null)}
          </div>
        </Portal>
      )}
    </Show>
  );
}
