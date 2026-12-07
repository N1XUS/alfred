// Entity dialog "Widget" tab: choose how this entity is shown on dashboards by default.
import { Icon } from "@rivetjs/kit/icon";
import { signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { RotateCcw, Save } from "lucide";
import { isAdmin } from "../api/store.ts";
import { Loading } from "../components/common.tsx";
import { entityChoice, ensurePrefs, prefsBackend, prefsLoaded, saveEntityChoice } from "./prefs.ts";
import type { WidgetChoice } from "./types.ts";
import { WidgetPicker } from "./WidgetPicker.tsx";

export function WidgetSettings(props: { entityId: string }) {
  const draft = signal<WidgetChoice | null>(null);
  const saving = signal(false);
  clientEffect(() => {
    void ensurePrefs();
  });
  const save = async (choice: WidgetChoice | null) => {
    saving.set(true);
    const ok = await saveEntityChoice(props.entityId, choice);
    saving.set(false);
    if (ok) toast.success(choice ? "Default widget saved" : "Back to the standard widget");
  };
  return (
    <div class="flex flex-col gap-4">
      <p class="text-sm text-muted">How this entity appears on the overview and in tile cards. A dashboard widget card can still pick another one.</p>
      {() =>
        !prefsLoaded() && prefsBackend() === "kv" ? (
          <Loading />
        ) : (
          untrack(() => (
            <WidgetPicker
              entityId={props.entityId}
              initial={entityChoice(props.entityId) ?? null}
              idPrefix={`wp-${props.entityId}`}
              onChange={(c) => draft.set(c)}
            />
          ))
        )
      }
      <div class="flex flex-wrap items-center gap-2">
        <Button variant="primary" isPending={saving()} isDisabled={!isAdmin() || !draft()} onPress={() => void save(draft())}>
          <Icon icon={Save} size={16} />
          Use as default
        </Button>
        <Button variant="ghost" isDisabled={!isAdmin() || !entityChoice(props.entityId)} onPress={() => void save(null)}>
          <Icon icon={RotateCcw} size={14} />
          Reset to standard
        </Button>
        {!isAdmin() && <span class="text-xs text-muted">Only administrators can change default widgets.</span>}
      </div>
    </div>
  );
}
