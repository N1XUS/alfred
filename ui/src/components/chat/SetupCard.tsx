// i18n: strict
// Chat setup card (`{kind: "setup", step}` hint, docs/journey.md): instead of "go to Settings → …", the step's why
// and one button that opens the same setup sheet as the Home "Next step" card. Once the hub reports the step done
// the card says so. Steps about the home are for admins (the hub only sends them to admins).
import { Icon } from "@rivetjs/kit/icon";
import { computed } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { CircleCheck } from "lucide";
import { isAdmin } from "../../api/store.ts";
import type { SetupStep } from "../../api/hints.ts";
import { journey, openSetup, refreshJourney } from "../../lib/journey.ts";
import { t } from "../../lib/i18n.ts";
import { stepAction, stepIcon, stepTitle, stepWhy } from "../setupSteps.ts";
import { CARD } from "./AnswerCards.tsx";

export function SetupCard(props: { step: SetupStep }) {
  const id = props.step;
  // Fresh state: the step may have been finished since the Home last asked.
  clientEffect(() => void refreshJourney());
  const done = computed(() => !!journey()?.steps.find((s) => s.id === id)?.done);
  return (
    <>
      {id !== "phone" && !isAdmin() ? null : (
        <div class={[CARD, "flex items-start gap-3 rounded-2xl border border-separator bg-surface p-3 shadow-xs"]}>
          <span class="flex size-8 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground" aria-hidden="true">
            <Icon icon={stepIcon(id)} size={16} />
          </span>
          <div class="min-w-0 flex-1">
            <p class="text-sm font-medium leading-snug text-foreground">{stepTitle(id)}</p>
            {done() ? (
              <p class="mt-0.5 flex items-center gap-1 text-xs text-success">
                <Icon icon={CircleCheck} size={12} />
                {t("home.journey.done")}
              </p>
            ) : (
              <>
                <p class="text-xs leading-snug text-muted">{stepWhy(id)}</p>
                <Button size="sm" variant="primary" class="mt-2 rounded-full" onPress={() => openSetup(id)}>
                  {stepAction(id)}
                </Button>
              </>
            )}
          </div>
        </div>
      )}
    </>
  );
}
