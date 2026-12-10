// i18n: strict
// Pending agent confirmations (sensitive MCP / assistant actions waiting for a human), shared by the floating
// approval card (McpConfirmations), the inbox and chat chips. Kept fresh by McpConfirmations (always mounted).
import { computed, signal } from "@rivetjs/reactivity";
import { toast } from "@rivetjs/ui/toast";
import { mcpApi, type McpConfirmation } from "../api/mcp.ts";
import { attempt } from "../api/store.ts";
import { t } from "./i18n.ts";

export const pending = signal<McpConfirmation[]>([]);
/** Ids being approved / denied (hidden right away, restored on failure). */
const settling = signal<string[]>([]);
/** Browser clock for expiry; 0 until the card's countdown first ticks. */
export const clock = signal(0);

/** Pending, not settling, not expired; newest first. */
export const approvals = computed(() => {
  const busy = settling();
  const t = clock();
  return pending()
    .filter((c) => !busy.includes(c.id) && (t === 0 || Date.parse(c.expires_at) > t))
    .sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at));
});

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

/** Approve or deny a confirmation (card, inbox and chat chips share this); resolves to true when the hub accepted it. */
export async function decideConfirmation(c: { id: string; summary: string }, approve: boolean): Promise<boolean> {
  if (settling().includes(c.id)) return false;
  settling.update((l) => [...l, c.id]);
  const ok = await attempt(async () => {
    if (approve) {
      const r = await mcpApi.approve(c.id);
      if (r.ok) toast.success(t("shell.approvals.approved"), { description: c.summary });
      else toast.danger(t("shell.approvals.action_failed"), { description: r.error ?? c.summary, timeout: 7000 });
    } else {
      await mcpApi.deny(c.id);
      toast(t("shell.approvals.denied"), { description: c.summary });
    }
    pending.update((l) => l.filter((x) => x.id !== c.id));
    return true;
  }, approve ? t("shell.approvals.approve_failed") : t("shell.approvals.deny_failed"));
  settling.update((l) => l.filter((id) => id !== c.id));
  void refreshConfirmations();
  return ok ?? false;
}
