// i18n: strict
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
import { t } from "../lib/i18n.ts";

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
    if (ok) toast.success(choice ? t("dashboards.widget.settings.saved") : t("dashboards.widget.settings.reset_done"));
  };
  return (
    <div class="flex flex-col gap-4">
      <p class="text-sm text-muted">{t("dashboards.widget.settings.intro")}</p>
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
          {t("dashboards.widget.settings.use_default")}
        </Button>
        <Button variant="ghost" isDisabled={!isAdmin() || !entityChoice(props.entityId)} onPress={() => void save(null)}>
          <Icon icon={RotateCcw} size={14} />
          {t("dashboards.widget.settings.reset")}
        </Button>
        {!isAdmin() && <span class="text-xs text-muted">{t("dashboards.widget.settings.admin_only")}</span>}
      </div>
    </div>
  );
}
