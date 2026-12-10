// Settings › Areas: rooms and other areas (name, icon, floor).
import { Icon } from "@rivetjs/kit/icon";
import { Tip } from "../../components/Tip.tsx";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Pencil, Plus, Trash2 } from "lucide";
import { api } from "../../api/client.ts";
import { areas, attempt, isAdmin, refreshAreas } from "../../api/store.ts";
import type { Area } from "../../api/types.ts";
import { Empty, FIELD, FormDialog } from "../../components/common.tsx";
import { confirm } from "../../components/confirm.tsx";
import { areaIcon } from "../../lib/icons.ts";

export function AreasSection() {
  const open = signal(false);
  const editing = signal<Area | null>(null);
  const name = signal("");
  const icon = signal("");
  const floor = signal("");
  const saving = signal(false);

  clientEffect(() => {
    void refreshAreas().catch(() => {});
  });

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
    if (!name().trim()) return toast.danger("An area needs a name");
    saving.set(true);
    const body = {
      name: name().trim(),
      icon: icon().trim() || null,
      floor: floor().trim() || null,
    };
    const a = editing();
    const ok = await attempt(
      () => (a ? api.updateArea(a.id, body) : api.createArea(body)),
      "Could not save area",
      a ? "Area updated" : "Area created",
    );
    saving.set(false);
    if (!ok) return;
    open.set(false);
    await refreshAreas().catch(() => {});
  };

  const remove = async (a: Area) => {
    const yes = await confirm({
      title: `Delete area “${a.name}”?`,
      body: "Devices and entities in it become unassigned.",
    });
    if (!yes) return;
    const ok = await attempt(
      () => api.deleteArea(a.id),
      "Could not delete area",
      "Area deleted",
    );
    if (ok) await refreshAreas().catch(() => {});
  };

  return (
    <div>
      <div class="mb-4 flex items-center justify-between gap-2">
        <p class="text-sm text-muted">
          Areas group devices on the overview and let you target a whole room.
        </p>
        {isAdmin() && (
          <Button variant="primary" size="sm" onPress={() => edit(null)}>
            <Icon icon={Plus} size={14} />
            Add area
          </Button>
        )}
      </div>
      {() =>
        !areas().length ? (
          <Empty
            icon={areaIcon("room")}
            title="No areas"
            description="Add rooms like Kitchen or Bedroom, then assign devices to them."
          />
        ) : (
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
                        ? `Floor ${a().floor}`
                        : a().id}
                    </p>
                  </div>
                  {isAdmin() && (
                    <>
                      <Tip label="Edit area">
                        <Button
                          isIconOnly
                          size="sm"
                          variant="ghost"
                          aria-label={`Edit ${a().name}`}
                          onPress={() => edit(a())}
                        >
                          <Icon icon={Pencil} size={14} />
                        </Button>
                      </Tip>
                      <Tip label="Delete area">
                        <Button
                          isIconOnly
                          size="sm"
                          variant="ghost"
                          aria-label={`Delete ${a().name}`}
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
        )
      }
      <FormDialog open={open} title={editing() ? "Edit area" : "New area"} size="sm" pending={saving()} onSave={save}>
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <TextField
            variant={FIELD}
            label="Name"
            value={name}
            isRequired
            placeholder="Kitchen"
          />
          <TextField
            variant={FIELD}
            label="Icon (optional)"
            value={icon}
            placeholder="cooking-pot"
            description="A lucide icon name."
          />
          <TextField
            variant={FIELD}
            label="Floor (optional)"
            value={floor}
            placeholder="0"
          />
          <button type="submit" class="hidden" />
        </form>
      </FormDialog>
    </div>
  );
}
