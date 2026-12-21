// i18n: strict
// Home "Next step" (setup journey, docs/journey.md): one quiet card above the composer with the single step the hub
// suggests now — why it helps, a button that finishes it in place (components/SetupSheet.tsx), "Not now" (3 days)
// and, in the ⋯ menu, "Don't suggest this" (with Undo). Never a modal; nothing at all when there is no step.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Card } from "@rivetjs/ui/card";
import { Dropdown } from "@rivetjs/ui/dropdown";
import { Label } from "@rivetjs/ui/label";
import { toast } from "@rivetjs/ui/toast";
import { BellOff, Ellipsis } from "lucide";
import { attempt } from "../../api/store.ts";
import { dismissStep, openSetup, restoreStep, snoozeStep, type StepId } from "../../lib/journey.ts";
import { t } from "../../lib/i18n.ts";
import { stepAction, stepIcon, stepTitle, stepWhy } from "../setupSteps.ts";

export function NextStepCard(props: { step: StepId }) {
  const id = props.step;
  const busy = signal(false);
  const later = () => void attempt(() => snoozeStep(id), t("home.journey.failed"), undefined, busy);
  const never = async () => {
    if ((await attempt(() => dismissStep(id), t("home.journey.failed"), undefined, busy)) === undefined) return;
    toast(t("home.journey.dismissed"), {
      description: t("home.journey.dismissed_hint"),
      timeout: 8000,
      actionProps: { children: t("common.action.undo"), onPress: () => void attempt(() => restoreStep(id), t("home.journey.failed")) },
    });
  };
  return (
    <Card class="home-next home-card glass rounded-3xl" aria-label={t("home.journey.label")}>
      <div class="flex items-start gap-3">
        <span class="home-next__icon" aria-hidden="true">
          <Icon icon={stepIcon(id)} size={18} />
        </span>
        <div class="min-w-0 flex-1">
          <p class="text-[11px] font-medium uppercase tracking-wide text-muted">{t("home.journey.label")}</p>
          <Card.Title class="text-[15px] font-semibold leading-snug tracking-tight">{stepTitle(id)}</Card.Title>
          <Card.Description class="text-xs leading-snug text-muted">{stepWhy(id)}</Card.Description>
        </div>
        <Dropdown>
          <Button isIconOnly size="sm" variant="ghost" class="-me-1 -mt-1 shrink-0" aria-label={t("home.journey.more")} isDisabled={busy()}>
            <Icon icon={Ellipsis} size={16} />
          </Button>
          <Dropdown.Popover placement="bottom end">
            <Dropdown.Menu aria-label={t("home.journey.more")} onAction={() => void never()}>
              <Dropdown.Item id="never" textValue={t("home.journey.dont_suggest")}>
                <Icon icon={BellOff} size={16} />
                <Label>{t("home.journey.dont_suggest")}</Label>
              </Dropdown.Item>
            </Dropdown.Menu>
          </Dropdown.Popover>
        </Dropdown>
      </div>
      <Card.Footer class="flex flex-wrap gap-2 ps-[42px]">
        <Button size="sm" variant="primary" class="rounded-full" isDisabled={busy()} onPress={() => openSetup(id)}>
          {stepAction(id)}
        </Button>
        <Button size="sm" variant="ghost" class="rounded-full" isPending={busy()} onPress={later}>
          {t("home.common.not_now")}
        </Button>
      </Card.Footer>
    </Card>
  );
}
