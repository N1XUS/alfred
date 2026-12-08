// Home glance: automations Alfred proposes from repeated manual actions, the devices present and energy patterns.
// One tap to automate, "Not now" snoozes a week, "No" dismisses for good. Nothing is created without this explicit yes.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { Sparkles } from "lucide";
import { errorMessage } from "../../api/client.ts";
import { acceptIdea, dismissIdea, ideas, type Idea } from "../../lib/ideas.ts";
import { GlassCard } from "./Cards.tsx";

function IdeaRow(props: { idea: Idea }) {
  const busy = signal<"" | "yes" | "later" | "no">("");
  const i = props.idea;
  const run = async (what: "yes" | "later" | "no") => {
    busy.set(what);
    try {
      if (what === "yes") toast.success("Automation created", { description: await acceptIdea(i.id) });
      else await dismissIdea(i.id, what === "later");
    } catch (err) {
      toast.danger("Could not update the suggestion", { description: errorMessage(err) });
      busy.set("");
    }
  };
  return (
    <li class="flex flex-col gap-2 py-3">
      <div class="flex gap-2.5">
        <Icon icon={Sparkles} size={16} class="mt-0.5 shrink-0 text-accent" />
        <div class="min-w-0">
          <p class="text-sm font-medium leading-snug text-foreground">{i.title}</p>
          <p class="text-xs leading-snug text-muted">{i.why}</p>
        </div>
      </div>
      <div class="flex flex-wrap gap-2 pl-[26px]">
        <Button size="sm" variant="primary" class="rounded-full" isPending={busy() === "yes"} isDisabled={busy() !== ""} onPress={() => run("yes")}>
          Automate it
        </Button>
        <Button size="sm" variant="secondary" class="rounded-full" isPending={busy() === "later"} isDisabled={busy() !== ""} onPress={() => run("later")}>
          Not now
        </Button>
        <Button size="sm" variant="ghost" class="rounded-full" isPending={busy() === "no"} isDisabled={busy() !== ""} onPress={() => run("no")}>
          No
        </Button>
      </div>
    </li>
  );
}

export function IdeasCard(props: { onClose: () => void }) {
  return (
    <GlassCard label="Ideas from Alfred" title="Ideas from Alfred" subtitle="Automations that fit how your home is used" onClose={props.onClose}>
      {() =>
        ideas().length ? (
          <ul class="flex flex-col divide-y divide-separator/60">
            <For each={ideas()} by={(i) => i.id}>
              {(i) => <IdeaRow idea={i()} />}
            </For>
          </ul>
        ) : (
          <p class="py-3 text-sm text-muted">No new ideas right now. Alfred keeps learning from your routines.</p>
        )
      }
    </GlassCard>
  );
}
