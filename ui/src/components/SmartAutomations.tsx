// Automations page: built-in behaviours of features (heating today) listed as "smart automations" next to the user's
// own rules: what each does in plain words, an on/off switch, "Change with Alfred" to adjust it in chat, and
// "Take control" to turn a simple one into plain automations you edit yourself.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { Switch } from "@rivetjs/ui/switch";
import { toast } from "@rivetjs/ui/toast";
import { CircleAlert, Flame, MessageCircle, SquarePen } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { heatingApi, type SmartAutomation, type TakeControlPlan } from "../api/heating.ts";
import { attempt, isAdmin } from "../api/store.ts";
import { ask } from "../lib/chat.ts";
import { navigate } from "../router.ts";
import { Tip } from "./Tip.tsx";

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
        toast.danger(`Could not ${want ? "turn on" : "turn off"} “${props.item.name}”`, { description: errorMessage(err) });
      }
      busy.set(false);
    })();
  });
  return (
    <li class="flex items-start gap-3 px-4 py-3">
      <Icon icon={Flame} size={16} class="mt-0.5 shrink-0 text-warning" />
      <div class="min-w-0 flex-1">
        <p class="text-sm font-medium">{props.item.name}</p>
        <p class="text-xs text-muted">{props.item.plain}</p>
      </div>
      {isAdmin() && props.item.convertible && props.item.enabled && (
        <Tip label="Take control">
          <Button isIconOnly size="sm" variant="ghost" aria-label={`Take control of “${props.item.name}”`} onPress={() => props.onTakeControl(props.item)}>
            <Icon icon={SquarePen} size={14} />
          </Button>
        </Tip>
      )}
      {isAdmin() && (
        <Tip label="Change with Alfred">
          <Button
            isIconOnly
            size="sm"
            variant="ghost"
            aria-label={`Change “${props.item.name}” with Alfred`}
            onPress={() => {
              navigate("/");
              void ask(`I want to adjust the heating's “${props.item.name}” behaviour. Currently: ${props.item.plain} What can I change?`);
            }}
          >
            <Icon icon={MessageCircle} size={14} />
          </Button>
        </Tip>
      )}
      <Switch isSelected={on} isDisabled={!isAdmin() || busy()} aria-label={`${props.item.name} on/off`} />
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
    busy.set(true);
    const r = await attempt(() => heatingApi.takeControl(item.id), "Could not take control", undefined);
    busy.set(false);
    if (!r) return;
    open.set(false);
    toast.success(`${r.automations.length === 1 ? "1 automation" : `${r.automations.length} automations`} created`, {
      description: `“${item.name}” is now yours to edit; the built-in one is off.`,
    });
    props.onCreated?.();
    await load();
  };

  return (
    <>
      {() =>
        items().length > 0 && (
          <section class="mt-8 flex flex-col gap-2" aria-label="Smart automations">
            <div>
              <h2 class="font-semibold">Smart automations</h2>
              <p class="text-sm text-muted">Built into features you set up. Alfred runs them for you; switch one off to handle it yourself.</p>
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
      <Modal.Content isOpen={open} size="sm">
        <Modal.Header>
          <Modal.Heading>Take control of “{target()?.name ?? ""}”?</Modal.Heading>
        </Modal.Header>
        <Modal.Body>
          {() =>
            planError() ? (
              <p class="text-sm text-danger">{planError()}</p>
            ) : !plan() ? (
              <p class="text-sm text-muted">Working out the automations…</p>
            ) : (
              <div class="flex flex-col gap-3 text-sm">
                <p class="text-muted">Alfred turns the built-in behaviour off and creates these automations, which you can edit like any other:</p>
                <ul class="flex flex-col gap-1">
                  {plan()!.automations.map((a) => (
                    <li class="rounded-xl bg-default px-3 py-2 font-medium">{a.alias}</li>
                  ))}
                </ul>
                {plan()!.lost.length > 0 && (
                  <div>
                    <p class="mb-1 flex items-center gap-1.5 font-medium text-warning">
                      <Icon icon={CircleAlert} size={14} />
                      The automations can't do this
                    </p>
                    <ul class="list-disc pl-5 text-muted">
                      {plan()!.lost.map((l) => (
                        <li>{l}</li>
                      ))}
                    </ul>
                  </div>
                )}
                <p class="text-xs text-muted">To undo, delete the automations and switch the built-in one back on.</p>
              </div>
            )
          }
        </Modal.Body>
        <Modal.Footer>
          <Button slot="close" variant="secondary">
            Cancel
          </Button>
          <Button variant="primary" isPending={busy()} isDisabled={!plan()} onPress={confirm}>
            Take control
          </Button>
        </Modal.Footer>
      </Modal.Content>
    </>
  );
}
