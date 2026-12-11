// i18n: strict
// Automations page: built-in behaviours of features (heating today) listed as "smart automations" next to the user's
// own rules: what each does in plain words, an on/off switch, "Change with Alfred" to adjust it in chat, and
// "Take control" to turn a simple one into plain automations you edit yourself.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Switch } from "@rivetjs/ui/switch";
import { toast } from "@rivetjs/ui/toast";
import { CircleAlert, Flame, MessageCircle, SquarePen } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { heatingApi, type SmartAutomation, type TakeControlPlan } from "../api/heating.ts";
import { attempt, isAdmin } from "../api/store.ts";
import { ask } from "../lib/chat.ts";
import { hubText, t, type HubI18n } from "../lib/i18n.ts";
import { navigate } from "../router.ts";
import { Tip } from "./Tip.tsx";
import { FormDialog } from "./common.tsx";

function SmartRow(props: { item: SmartAutomation; onTakeControl: (item: SmartAutomation) => void }) {
  const on = signal(props.item.enabled);
  const busy = signal(false);
  // Last value the hub confirmed; the effect only saves when the switch differs from it.
  let saved = props.item.enabled;
  clientEffect(() => {
    const want = on();
    if (want === saved) return;
    saved = want;
    busy.set(true);
    void (async () => {
      try {
        await api.callService("heating", "set_automation_enabled", { id: props.item.id, enabled: want });
      } catch (err) {
        saved = !want;
        on.set(!want);
        toast.danger(want ? t("automations.smart.turn_on_failed", { name: hubText(props.item, "name") }) : t("automations.smart.turn_off_failed", { name: hubText(props.item, "name") }), {
          description: errorMessage(err),
        });
      }
      busy.set(false);
    })();
  });
  return (
    <li class="flex items-start gap-3 px-4 py-3">
      <Icon icon={Flame} size={16} class="mt-0.5 shrink-0 text-warning" />
      <div class="min-w-0 flex-1">
        <p class="text-sm font-medium">{hubText(props.item, "name")}</p>
        <p class="text-xs text-muted">{hubText(props.item, "plain")}</p>
      </div>
      {isAdmin() && props.item.convertible && props.item.enabled && (
        <Tip label={t("automations.smart.take_control")}>
          <Button isIconOnly size="sm" variant="ghost" aria-label={t("automations.smart.take_control_of", { name: hubText(props.item, "name") })} onPress={() => props.onTakeControl(props.item)}>
            <Icon icon={SquarePen} size={14} />
          </Button>
        </Tip>
      )}
      {isAdmin() && (
        <Tip label={t("automations.smart.change_with_alfred")}>
          <Button
            isIconOnly
            size="sm"
            variant="ghost"
            aria-label={t("automations.smart.change_name_with_alfred", { name: hubText(props.item, "name") })}
            onPress={() => {
              navigate("/");
              void ask(t("automations.smart.ask", { name: hubText(props.item, "name"), plain: hubText(props.item, "plain") }));
            }}
          >
            <Icon icon={MessageCircle} size={14} />
          </Button>
        </Tip>
      )}
      <Switch isSelected={on} isDisabled={!isAdmin() || busy()} aria-label={t("automations.smart.on_off", { name: hubText(props.item, "name") })} />
    </li>
  );
}

/** `onCreated`: the page reloads its own automation list after a take-control. */
export function SmartAutomations(props: { onCreated?: () => void } = {}) {
  const items = signal<SmartAutomation[]>([]);
  const load = async () => {
    try {
      items.set(await heatingApi.automations());
    } catch {
      items.set([]);
    }
  };
  clientEffect(() => {
    void load();
  });

  // "Take control": preview what gets created and what is lost, then convert.
  const open = signal(false);
  const target = signal<SmartAutomation | null>(null);
  const plan = signal<TakeControlPlan | null>(null);
  const planError = signal("");
  const busy = signal(false);
  const takeControl = async (item: SmartAutomation) => {
    target.set(item);
    plan.set(null);
    planError.set("");
    open.set(true);
    try {
      plan.set(await heatingApi.takeControlPlan(item.id));
    } catch (err) {
      planError.set(errorMessage(err));
    }
  };
  const confirm = async () => {
    const item = target();
    if (!item) return;
    const r = await attempt(() => heatingApi.takeControl(item.id), t("automations.smart.take_control_failed"), undefined, busy);
    if (!r) return;
    open.set(false);
    toast.success(t("automations.smart.created", { n: r.automations.length }), {
      description: t("automations.smart.created_hint", { name: hubText(item, "name") }),
    });
    props.onCreated?.();
    await load();
  };

  return (
    <>
      {() =>
        items().length > 0 && (
          <section class="mt-8 flex flex-col gap-2" aria-label={t("automations.smart.title")}>
            <div>
              <h2 class="font-semibold">{t("automations.smart.title")}</h2>
              <p class="text-sm text-muted">{t("automations.smart.hint")}</p>
            </div>
            <ul class="flex flex-col divide-y divide-separator overflow-hidden rounded-2xl border border-separator bg-surface shadow-xs">
              {/* Keyed on the state too, so a row re-creates (fresh switch) when the hub changes it. */}
              <For each={items()} by={(a) => `${a.id}:${a.enabled}`}>
                {(a) => <SmartRow item={a()} onTakeControl={takeControl} />}
              </For>
            </ul>
          </section>
        )
      }
      <FormDialog open={open} title={t("automations.smart.take_control_q", { name: target() ? hubText(target()!, "name") : "" })} size="sm" saveLabel={t("automations.smart.take_control")} pending={busy()} isDisabled={!plan()} onSave={confirm}>
        {() =>
          planError() ? (
            <p class="text-sm text-danger">{planError()}</p>
          ) : !plan() ? (
            <p class="text-sm text-muted">{t("automations.smart.planning")}</p>
          ) : (
            <div class="flex flex-col gap-3 text-sm">
              <p class="text-muted">{t("automations.smart.plan_intro")}</p>
              <ul class="flex flex-col gap-1">
                {plan()!.automations.map((a) => (
                  <li class="rounded-xl bg-default px-3 py-2 font-medium">{a.alias}</li>
                ))}
              </ul>
              {plan()!.lost.length > 0 && (
                <div>
                  <p class="mb-1 flex items-center gap-1.5 font-medium text-warning">
                    <Icon icon={CircleAlert} size={14} />
                    {t("automations.smart.lost")}
                  </p>
                  <ul class="list-disc ps-5 text-muted">
                    {plan()!.lost.map((l, i) => {
                      const line: { text: string; i18n?: HubI18n | null } = { text: l, i18n: plan()!.lost_i18n?.[i] };
                      return <li>{hubText(line, "text")}</li>;
                    })}
                  </ul>
                </div>
              )}
              <p class="text-xs text-muted">{t("automations.smart.undo_hint")}</p>
            </div>
          )
        }
      </FormDialog>
    </>
  );
}
