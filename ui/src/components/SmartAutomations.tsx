// Automations page: built-in behaviours of features (heating today) listed as "smart automations" next to the user's
// own rules: what each does in plain words, an on/off switch, and "Change with Alfred" to adjust it in chat.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Switch } from "@rivetjs/ui/switch";
import { toast } from "@rivetjs/ui/toast";
import { Flame, MessageCircle } from "lucide";
import { api, errorMessage } from "../api/client.ts";
import { heatingApi, type SmartAutomation } from "../api/heating.ts";
import { isAdmin } from "../api/store.ts";
import { ask } from "../lib/chat.ts";
import { navigate } from "../router.ts";
import { Tip } from "./Tip.tsx";

function SmartRow(props: { item: SmartAutomation }) {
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

export function SmartAutomations() {
  const items = signal<SmartAutomation[]>([]);
  clientEffect(() => {
    void (async () => {
      try {
        items.set(await heatingApi.automations());
      } catch {
        items.set([]);
      }
    })();
  });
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
              <For each={items()} by={(a) => a.id}>
                {(a) => <SmartRow item={a()} />}
              </For>
            </ul>
          </section>
        )
      }
    </>
  );
}
