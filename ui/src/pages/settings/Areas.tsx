// i18n: strict
// Settings › Areas: rooms and other areas (name, icon, floor).
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../../components/Tip.tsx";
import { computed, signal } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Pencil, Plus, Trash2 } from "lucide";
import { api } from "../../api/client.ts";
import { areas, attempt, isAdmin } from "../../api/store.ts";
import type { Area } from "../../api/types.ts";
import { Empty, FIELD, FormDialog, Loaded, useLoad } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { t } from "../../lib/i18n.ts";
import { areaIcon } from "../../lib/icons.ts";

export function AreasSection() {
  const open = signal(false);
  const editing = signal<Area | null>(null);
  const name = signal("");
  const icon = signal("");
  const floor = signal("");
  const saving = signal(false);

  // Fresh list on open (also refreshes the shared store); loading and errors show instead of an empty list.
  const loader = useLoad(() => api.areas(), { onLoad: (v) => areas.set(v) });
  const reload = () => loader.reload();

  const sorted = computed(() =>
    [...areas()].sort(
      (a, b) =>
        String(a.floor ?? "").localeCompare(String(b.floor ?? ""), undefined, {
          numeric: true,
        }) || a.name.localeCompare(b.name),
    ),
  );

  const edit = (a: Area | null) => {
    editing.set(a);
    name.set(a?.name ?? "");
    icon.set(a?.icon ?? "");
    floor.set(
      a?.floor !== null && a?.floor !== undefined ? String(a.floor) : "",
    );
    open.set(true);
  };

  const save = async () => {
    if (!name().trim()) return toast.danger(t("admin.areas.name_required"));
    saving.set(true);
    const body = {
      name: name().trim(),
      icon: icon().trim() || null,
      floor: floor().trim() || null,
    };
    const a = editing();
    const ok = await attempt(
      () => (a ? api.updateArea(a.id, body) : api.createArea(body)),
      t("admin.areas.save_failed"),
      a ? t("admin.areas.updated") : t("admin.areas.created"),
    );
    saving.set(false);
    if (!ok) return;
    open.set(false);
    await reload();
  };

  const remove = async (a: Area) => {
    const yes = await confirm({
      title: t("admin.areas.delete_q", { name: a.name }),
      body: t("admin.areas.delete_body"),
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.deleteArea(a.id),
      t("admin.areas.delete_failed"),
      t("admin.areas.deleted"),
    );
    if (ok) await reload();
  };

  return (
    <div>
      <div class="mb-4 flex items-center justify-between gap-2">
        <p class="text-sm text-muted">
          {t("admin.areas.intro")}
        </p>
        {isAdmin() && (
          <Button variant="primary" size="sm" onPress={() => edit(null)}>
            <Icon icon={Plus} size={14} />
            {t("admin.areas.add")}
          </Button>
        )}
      </div>
      <Loaded
        of={loader}
        keepData
        empty={() => (
          <Empty
            icon={areaIcon("room")}
            title={t("admin.areas.empty")}
            description={t("admin.areas.empty_hint")}
          />
        )}
      >
        {() => (
          <div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
            <For each={sorted()} by={(a) => a.id}>
              {(a) => (
                <div class="flex items-center gap-3 rounded-2xl border border-separator bg-surface p-3 shadow-xs">
                  <div class="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground">
                    <Icon icon={areaIcon(a().icon, a().name)} size={20} />
                  </div>
                  <div class="min-w-0 flex-1">
                    <p class="truncate font-medium">{a().name}</p>
                    <p class="truncate text-xs text-muted">
                      {a().floor !== null &&
                      a().floor !== undefined &&
                      a().floor !== ""
                        ? t("admin.areas.floor_n", { floor: String(a().floor) })
                        : a().id}
                    </p>
                  </div>
                  {isAdmin() && (
                    <>
                      <Tip label={t("admin.areas.edit")}>
                        <Button
                          isIconOnly
                          size="sm"
                          variant="ghost"
                          aria-label={t("admin.areas.edit_named", { name: a().name })}
                          onPress={() => edit(a())}
                        >
                          <Icon icon={Pencil} size={14} />
                        </Button>
                      </Tip>
                      <Tip label={t("admin.areas.delete")}>
                        <Button
                          isIconOnly
                          size="sm"
                          variant="ghost"
                          aria-label={t("admin.areas.delete_named", { name: a().name })}
                          onPress={() => remove(a())}
                        >
                          <Icon icon={Trash2} size={14} />
                        </Button>
                      </Tip>
                    </>
                  )}
                </div>
              )}
            </For>
          </div>
        )}
      </Loaded>
      <FormDialog open={open} title={editing() ? t("admin.areas.edit") : t("admin.areas.new")} size="sm" pending={saving()} onSave={save}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <TextField
            variant={FIELD}
            label={t("admin.areas.name")}
            value={name}
            isRequired
            placeholder={t("admin.areas.name_placeholder")}
          />
          <TextField
            variant={FIELD}
            label={t("admin.areas.icon")}
            value={icon}
            // i18n-ignore
            placeholder="cooking-pot"
            description={t("admin.areas.icon_hint")}
          />
          <TextField
            variant={FIELD}
            label={t("admin.areas.floor")}
            value={floor}
            placeholder="0"
          />
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
    </div>
  );
}
