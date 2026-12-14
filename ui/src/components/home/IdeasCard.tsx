// i18n: strict
// Home glance: automations Alfred proposes from repeated manual actions, the devices present and energy patterns.
// One tap to automate, "Not now" snoozes a week, "No" dismisses for good. Nothing is created without this explicit yes.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { Sparkles } from "lucide";
import { acceptIdea, dismissIdea, ideas, type Idea } from "../../lib/ideas.ts";
import { GlassCard } from "./Cards.tsx";
import { attempt, isAdmin } from "../../api/store.ts";
import { t } from "../../lib/i18n.ts";

function IdeaRow(props: { idea: Idea }) {
  const busy = signal<"" | "yes" | "later" | "no">("");
  const i = props.idea;
  const run = async (what: "yes" | "later" | "no") => {
    busy.set(what);
    const ok = await attempt(async () => {
      if (what === "yes") toast.success(t("home.ideas.created"), { description: await acceptIdea(i.id) });
      else await dismissIdea(i.id, what === "later");
      return true;
    }, t("home.ideas.update_failed"));
    if (!ok) busy.set("");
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
      {/* Accepting / dismissing is admin-only on the hub (learning.*); others read the idea only. */}
      <Show when={isAdmin()}>
        <div class="flex flex-wrap gap-2 ps-[26px]">
          <Button size="sm" variant="primary" class="rounded-full" isPending={busy() === "yes"} isDisabled={busy() !== ""} onPress={() => run("yes")}>
            {t("home.ideas.automate")}
          </Button>
          <Button size="sm" variant="secondary" class="rounded-full" isPending={busy() === "later"} isDisabled={busy() !== ""} onPress={() => run("later")}>
            {t("home.common.not_now")}
          </Button>
          <Button size="sm" variant="ghost" class="rounded-full" isPending={busy() === "no"} isDisabled={busy() !== ""} onPress={() => run("no")}>
            {t("home.ideas.no")}
          </Button>
        </div>
      </Show>
    </li>
  );
}

export function IdeasCard(props: { onClose: () => void }) {
  return (
    <GlassCard label={t("home.ideas.title")} title={t("home.ideas.title")} subtitle={t("home.ideas.subtitle")} onClose={props.onClose}>
      {() =>
        ideas().length ? (
          <ul class="flex flex-col divide-y divide-separator/60">
            <For each={ideas()} by={(i) => i.id}>
              {(i) => <IdeaRow idea={i()} />}
            </For>
          </ul>
        ) : (
          <p class="py-3 text-sm text-muted">{t("home.ideas.empty")}</p>
        )
      }
    </GlassCard>
  );
}
