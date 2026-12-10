// i18n: strict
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
import { computed, untrack } from "@rivetjs/reactivity";
import { clientEffect, Portal, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Check, ShieldAlert, X } from "lucide";
import type { McpConfirmation } from "../api/mcp.ts";
import { connection } from "../api/ws.ts";
import { approvals, clock, decideConfirmation, isSettling, pending, refreshConfirmations } from "../lib/approvals.ts";
import { inboxOpen } from "../lib/inbox.ts";
import { onHubEvent, poll } from "./live.tsx";
import { t } from "../lib/i18n.ts";

/** Fallback poll while the websocket is not connected. */
const OFFLINE_POLL_MS = 15000;
const EVENTS = ["mcp_confirmation_created", "mcp_confirmation_resolved"] as const;

type ApprovalPlacement = "auto" | "top" | "bottom-right" | "bottom";

const PLACEMENT: Record<ApprovalPlacement, string> = {
  // Mobile: above the composer; desktop: bottom-right corner.
  auto: "inset-x-3 bottom-[var(--mcp-approvals-bottom,calc(env(safe-area-inset-bottom)+5.5rem))] sm:inset-x-auto sm:end-5 sm:bottom-5 sm:w-[24rem]",
  top: "left-1/2 top-3 w-[min(24rem,calc(100vw-1.5rem))] -translate-x-1/2 sm:top-5",
  "bottom-right": "end-3 bottom-[var(--mcp-approvals-bottom,1.25rem)] w-[min(24rem,calc(100vw-1.5rem))] sm:end-5",
  bottom: "left-1/2 bottom-[var(--mcp-approvals-bottom,calc(env(safe-area-inset-bottom)+5.5rem))] w-[min(24rem,calc(100vw-1.5rem))] -translate-x-1/2",
};

const top = computed(() => approvals()[0] ?? null);
/** Re-create the card only when a different request comes to the front (not on every poll). */
const topId = computed(() => top()?.id ?? null);
const NONE: McpConfirmation = { id: "", created_at: "", expires_at: "", source: "", user: null, token_name: null, client: null, tool: "", summary: "", args: {} };
const more = computed(() => Math.max(0, approvals().length - 1));

function who(c: McpConfirmation): string {
  return [c.client ?? c.token_name ?? c.source, c.user].filter(Boolean).join(" · ");
}

function secondsLeft(c: McpConfirmation, t: number): number {
  return Math.max(0, Math.round((Date.parse(c.expires_at) - t) / 1000));
}

function countdown(s: number): string {
  return s >= 60 ? `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}` : t("shell.approvals.seconds", { s });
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
    <div class={["relative overflow-hidden", GLASS]} role="alertdialog" aria-label={t("shell.approvals.card_label")} aria-describedby="mcp-confirm-summary">
      <div class="flex items-start gap-3 p-3.5 pb-3">
        <span class="grid size-9 shrink-0 place-items-center rounded-xl bg-warning/15 text-warning">
          <Icon icon={ShieldAlert} size={18} />
        </span>
        <div class="min-w-0 flex-1">
          <p class="text-[11px] font-medium uppercase tracking-wide text-muted">{t("shell.approvals.needed")}</p>
          <p id="mcp-confirm-summary" class="text-sm font-semibold leading-snug">
            {props.c.summary}
          </p>
          <p class="mt-0.5 truncate text-xs text-muted">
            <span class="font-mono">{props.c.tool}</span>
            {who(props.c) ? ` · ${who(props.c)}` : ""}
          </p>
        </div>
        <span class="shrink-0 pt-0.5 text-xs font-medium tabular-nums text-muted" aria-label={t("shell.approvals.time_left")}>
          {clock() ? countdown(secondsLeft(props.c, clock())) : ""}
        </span>
      </div>
      <div class="flex items-center gap-2 px-3.5 pb-3.5">
        {more() > 0 && (
          <span class="rounded-full bg-default/60 px-2 py-0.5 text-xs font-medium text-muted" aria-label={t("shell.approvals.more_waiting", { n: more() })}>
            {t("shell.approvals.more", { n: more() })}
          </span>
        )}
        <div class="flex-1" />
        <Button size="sm" variant="tertiary" isDisabled={isSettling(props.c.id)} onPress={() => void decideConfirmation(props.c, false)}>
          <Icon icon={X} size={14} />
          {t("shell.approvals.deny")}
        </Button>
        <Button size="sm" variant="primary" isPending={isSettling(props.c.id)} onPress={() => void decideConfirmation(props.c, true)}>
          <Icon icon={Check} size={14} />
          {t("shell.approvals.approve")}
        </Button>
      </div>
      <div class="absolute inset-x-0 bottom-0 h-0.5 bg-warning/15" aria-hidden="true">
        <div
          class="h-full origin-left rtl:origin-right bg-warning transition-transform duration-1000 ease-linear"
          style={{ transform: `scaleX(${remaining(props.c, clock())})` }}
        />
      </div>
    </div>
  );
}

export function McpConfirmations(props: { placement?: ApprovalPlacement; class?: string }) {
  // Slow fallback poll only while the socket is down.
  poll(OFFLINE_POLL_MS, () => void refreshConfirmations(), { immediate: true, when: () => connection() !== "connected" });
  // Countdown tick, only while something is pending.
  clientEffect(() => {
    if (!pending().length) return;
    clock.set(Date.now());
    const id = setInterval(() => clock.set(Date.now()), 1000);
    return () => clearInterval(id);
  });
  // Push refresh: fetch and (re)subscribe whenever the socket is (re)connected.
  onHubEvent(EVENTS, () => void refreshConfirmations(), { refresh: true });
  const placement = () => PLACEMENT[props.placement ?? "auto"];
  const below = () => (props.placement ?? "auto") === "top";

  // The open inbox lists the same requests under "Needs you": no second card over it.
  return (
    <Show when={top() !== null && !inboxOpen()}>
      {() => (
        <Portal>
          <div
            class={["fixed z-[calc(var(--z-index-toast)+1)]", placement(), props.class]}
            data-rv-top-layer=""
            data-mcp-approvals=""
            role="region"
            aria-label={t("shell.approvals.region")}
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
