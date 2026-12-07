// Small rich chips for AI tool-result hints (`UiHint`): changed devices, saved automations / config with Undo,
// inline Approve / Deny for sensitive actions, and "undone" notes. Usage: `<AiChips hints={hintsFromTools(m().tools)} />`.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { Check, CircleCheck, Lightbulb, Settings2, ShieldAlert, Undo2, Workflow, X } from "lucide";
import { errorMessage } from "../api/client.ts";
import { aiApi, type UiHint } from "../api/mcp.ts";
import { href } from "../router.ts";
import { decideConfirmation } from "./McpConfirmations.tsx";
import { HousePlanCard } from "./HousePlanCard.tsx";

const PILL = "inline-flex max-w-full items-center gap-1.5 rounded-full border border-separator bg-surface/80 py-1 pl-2.5 pr-2.5 text-xs shadow-xs backdrop-blur";
const MINI = "h-6 min-w-0 gap-1 rounded-full px-2 text-xs";

function hintKey(h: UiHint, i: number): string {
  switch (h.kind) {
    case "automation_saved":
      return `a:${h.id}:${i}`;
    case "confirmation_required":
      return `c:${h.confirmation_id}`;
    case "house_plan":
      return `h:${h.draft_id ?? "saved"}`;
    default:
      return `${h.kind}:${i}`;
  }
}

export function AiChips(props: { hints: UiHint[]; class?: string }) {
  return (
    <>
      {props.hints.length > 0 && (
        <div class={["flex flex-wrap items-center gap-1.5", props.class]}>
          <For each={props.hints.map((h, i) => ({ key: hintKey(h, i), h }))} by={(x) => x.key}>
            {(x) => <Chip hint={x().h} />}
          </For>
        </div>
      )}
    </>
  );
}

function Chip(props: { hint: UiHint }) {
  const h = props.hint;
  switch (h.kind) {
    case "entities_changed":
      return (
        <>
          {h.entities.map((e) => (
            <span class={PILL} title={e.entity_id}>
              <Icon icon={Lightbulb} size={12} class="shrink-0 text-accent" />
              <span class="truncate font-medium">{e.name}</span>
              <span class="shrink-0 text-muted">{e.state}</span>
            </span>
          ))}
        </>
      );
    case "automation_saved":
      return (
        <UndoPill undoId={h.undo_id} icon={Workflow}>
          <span class="shrink-0 text-muted">{h.created ? "Automation created" : "Automation updated"}</span>
          <a href={href(`/automations/edit/${encodeURIComponent(h.id)}`)} class="truncate font-medium text-foreground hover:underline">
            {h.alias}
          </a>
        </UndoPill>
      );
    case "config_changed":
      return (
        <UndoPill undoId={h.undo_id} icon={Settings2}>
          <span class="truncate font-medium">{h.summary}</span>
        </UndoPill>
      );
    case "confirmation_required":
      return <ConfirmPill id={h.confirmation_id} summary={h.summary} expiresAt={h.expires_at} />;
    case "house_plan":
      return <HousePlanCard draftId={h.draft_id} />;
    case "undone":
      return (
        <span class={[PILL, "text-muted"]}>
          <Icon icon={Undo2} size={12} class="shrink-0" />
          <span class="truncate">Undone: {h.summary}</span>
        </span>
      );
    default:
      return null;
  }
}

function UndoPill(props: { undoId: string | null; icon: typeof Workflow; children?: Content }) {
  const state = signal<"idle" | "busy" | "undone">("idle");
  const summary = signal("");
  const undo = async () => {
    const id = props.undoId;
    if (!id || state() !== "idle") return;
    state.set("busy");
    try {
      const r = await aiApi.undo(id);
      if (!r.ok) throw new Error(r.summary || "Nothing to undo");
      summary.set(r.summary);
      state.set("undone");
    } catch (err) {
      state.set("idle");
      toast.danger("Undo failed", { description: errorMessage(err), timeout: 7000 });
    }
  };
  return (
    <>
      {state() === "undone" ? (
        <span class={[PILL, "text-muted"]}>
          <Icon icon={Undo2} size={12} class="shrink-0" />
          <span class="truncate">Undone{summary() ? `: ${summary()}` : ""}</span>
        </span>
      ) : (
        <span class={[PILL, props.undoId && "pr-1"]}>
          <Icon icon={props.icon} size={12} class="shrink-0 text-accent" />
          {props.children}
          {props.undoId && (
            <Button size="sm" variant="ghost" class={MINI} isPending={state() === "busy"} onPress={() => void undo()}>
              <Icon icon={Undo2} size={12} />
              Undo
            </Button>
          )}
        </span>
      )}
    </>
  );
}

function ConfirmPill(props: { id: string; summary: string; expiresAt: string }) {
  const state = signal<"idle" | "busy" | "approved" | "denied">("idle");
  const decide = async (approve: boolean) => {
    if (state() !== "idle") return;
    state.set("busy");
    const ok = await decideConfirmation({ id: props.id, summary: props.summary }, approve);
    state.set(ok ? (approve ? "approved" : "denied") : "idle");
  };
  return (
    <>
      {state() === "approved" || state() === "denied" ? (
        <span class={[PILL, "text-muted"]}>
          <Icon icon={state() === "approved" ? CircleCheck : X} size={12} class={state() === "approved" ? "shrink-0 text-success" : "shrink-0"} />
          <span class="truncate">
            {state() === "approved" ? "Approved" : "Denied"}: {props.summary}
          </span>
        </span>
      ) : (
        <span class={[PILL, "border-warning/40 bg-warning/10 pr-1"]}>
          <Icon icon={ShieldAlert} size={12} class="shrink-0 text-warning" />
          <span class="truncate font-medium">{props.summary}</span>
          <Button size="sm" variant="ghost" class={MINI} isDisabled={state() === "busy"} onPress={() => void decide(false)}>
            <Icon icon={X} size={12} />
            Deny
          </Button>
          <Button size="sm" variant="primary" class={MINI} isPending={state() === "busy"} onPress={() => void decide(true)}>
            <Icon icon={Check} size={12} />
            Approve
          </Button>
        </span>
      )}
    </>
  );
}
