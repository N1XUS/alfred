// Home glance: what Alfred did in the last 24 h (automation runs and actions people asked for in chat or over MCP
// that changed something), each with its reason and one-tap Undo, today's heating in one line, and automations the household keeps undoing ("Pause it",
// "Keep it", or tell Alfred what to change). Opening the card marks everything seen.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { Flame, Hand, MessageCircle, Plug, Sparkles, Undo2, Workflow } from "lucide";
import { errorMessage } from "../../api/client.ts";
import { isAdmin } from "../../api/store.ts";
import { brief, keepFromBrief, markBriefSeen, pauseFromBrief, undoBrief, type BriefAttention, type BriefItem } from "../../lib/brief.ts";
import { GlassCard } from "./Cards.tsx";
import { startDraft } from "./Composer.tsx";

const time = (iso: string) => {
  const d = new Date(iso);
  const today = new Date().toDateString() === d.toDateString();
  const hm = d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  return today ? hm : `Yesterday ${hm}`;
};

function ItemRow(props: { item: BriefItem }) {
  const busy = signal(false);
  const i = props.item;
  const undo = async () => {
    busy.set(true);
    try {
      await undoBrief(i.id);
      toast.success("Put back", { description: i.changes.length === 1 ? i.changes[0]!.name : `${i.changes.length} devices` });
    } catch (err) {
      toast.danger("Could not undo", { description: errorMessage(err) });
    } finally {
      busy.set(false);
    }
  };
  const state = i.undone ? "Undone" : i.reverted ? "You changed it back" : "";
  return (
    <li class="flex gap-2.5 py-2.5" data-new={i.new || undefined}>
      <Icon
        icon={i.by === "assistant" ? MessageCircle : i.by === "mcp" ? Plug : i.learned ? Sparkles : Workflow}
        size={16}
        class={["mt-0.5 shrink-0", i.learned ? "text-accent" : "text-muted"]}
        aria-label={i.by === "automation" ? (i.learned ? "Routine Alfred learned" : "Automation") : "Asked for"}
      />
      <div class="min-w-0 flex-1">
        <p class={["text-sm leading-snug", state ? "text-muted line-through decoration-muted/50" : "text-foreground"]}>{i.text}</p>
        <p class="text-xs leading-snug text-muted">
          <span class="tabular-nums">{time(i.at)}</span> · {i.why}
          {i.learned ? " · a routine Alfred learned" : ""}
        </p>
        {state ? <p class="text-xs text-muted">{state}</p> : null}
      </div>
      <Show when={isAdmin() && i.can_undo && !i.reverted}>
        <Button size="sm" variant="ghost" class="shrink-0 rounded-full" isPending={busy()} aria-label={`Undo: ${i.text}`} onPress={() => void undo()}>
          <Icon icon={Undo2} size={14} />
          Undo
        </Button>
      </Show>
    </li>
  );
}

function AttentionRow(props: { a: BriefAttention; onClose: () => void }) {
  const busy = signal<"" | "pause" | "keep">("");
  const a = props.a;
  const run = async (what: "pause" | "keep") => {
    busy.set(what);
    try {
      if (what === "pause") {
        await pauseFromBrief(a.automation);
        toast.success(`Paused “${a.name}”`, { description: "Turn it back on under Automations." });
      } else await keepFromBrief(a.automation);
    } catch (err) {
      toast.danger("Could not update the automation", { description: errorMessage(err) });
      busy.set("");
    }
  };
  return (
    <li class="home-brief__attention flex flex-col gap-2 rounded-2xl p-3">
      <div class="flex gap-2.5">
        <Icon icon={Hand} size={16} class="home-brief__icon mt-0.5 shrink-0" data-tone="warn" />
        <p class="text-sm leading-snug text-foreground">{a.text}</p>
      </div>
      <Show when={isAdmin()}>
        <div class="flex flex-wrap gap-2 pl-[26px]">
          <Button size="sm" variant="secondary" class="rounded-full" isPending={busy() === "pause"} isDisabled={busy() !== ""} onPress={() => void run("pause")}>
            Pause it
          </Button>
          <Button
            size="sm"
            variant="secondary"
            class="rounded-full"
            isDisabled={busy() !== ""}
            onPress={() => {
              props.onClose();
              startDraft(`Change the automation “${a.name}” so that `);
            }}
          >
            Tell Alfred what to change
          </Button>
          <Button size="sm" variant="ghost" class="rounded-full" isPending={busy() === "keep"} isDisabled={busy() !== ""} onPress={() => void run("keep")}>
            Keep it
          </Button>
        </div>
      </Show>
    </li>
  );
}

export function BriefCard(props: { onClose: () => void }) {
  clientEffect(() => {
    void markBriefSeen();
  });
  return (
    <GlassCard label="What Alfred did" title="What Alfred did" subtitle={() => brief()?.headline ?? ""} onClose={props.onClose}>
      {() => {
        const b = brief();
        if (!b) return <p class="py-3 text-sm text-muted">Loading…</p>;
        return (
          <div class="flex flex-col gap-2">
            <Show when={b.attention.length > 0}>
              <ul class="flex flex-col gap-2 pt-1" aria-label="Needs your say">
                <For each={b.attention} by={(a) => a.automation}>
                  {(a) => <AttentionRow a={a()} onClose={props.onClose} />}
                </For>
              </ul>
            </Show>
            <Show when={!!b.heating}>
              <p class="flex gap-2.5 pt-1 text-sm leading-snug text-foreground">
                <Icon icon={Flame} size={16} class="home-brief__icon mt-0.5 shrink-0" data-tone="heat" />
                <span>
                  {b.heating!.text}
                  {b.heating!.adjustments > 0 ? <span class="text-muted"> {b.heating!.adjustments} adjustments in the last 24 h.</span> : null}
                </span>
              </p>
            </Show>
            {b.items.length ? (
              <ul class="flex flex-col divide-y divide-separator/60">
                <For each={b.items} by={(i) => `${i.id}:${i.undone ?? ""}:${i.reverted ?? ""}`}>
                  {(i) => <ItemRow item={i()} />}
                </For>
              </ul>
            ) : (
              <p class="py-2 text-sm text-muted">When your automations, routines Alfred learned, or things you ask Alfred to do change something, it shows up here with the reason, and you can undo it.</p>
            )}
          </div>
        );
      }}
    </GlassCard>
  );
}
