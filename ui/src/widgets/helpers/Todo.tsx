// i18n: strict
// todo.list: items of a to-do list (todo.get_items) with add, complete, move up and remove.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Input } from "@rivetjs/ui/input";
import { ChevronUp, Circle, CircleCheck, Eraser, Plus, Trash2 } from "lucide";
import { api } from "../../api/client.ts";
import { callService } from "../../api/store.ts";
import { dateTime, dayLabel } from "../../lib/format.ts";
import { entity } from "../../api/ws.ts";
import { FIELD } from "../../components/common.tsx";
import { EntityTitle, WidgetFrame } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";

interface TodoItem {
  uid: string;
  summary: string;
  status: "needs_action" | "completed";
  description?: string;
  due?: string;
}

/** Due date / time of an item in words (all-day `YYYY-MM-DD` as "Tomorrow", "Monday, 12 Jan", …). */
const dueText = (due: string | undefined) => (!due ? "" : due.length === 10 ? dayLabel(due) : dateTime(due));

export function TodoList(props: { entityId: string; preview?: boolean; maxHeight?: string }) {
  const st = entity(props.entityId);
  const items = signal<TodoItem[]>([]);
  const draft = signal("");
  const load = async () => {
    try {
      const r = await api.callService("todo", "get_items", { entity_id: props.entityId });
      const resp = r?.response as Record<string, { items?: TodoItem[] }> | null;
      items.set(resp?.[props.entityId]?.items ?? []);
    } catch {
      items.set([]);
    }
  };
  clientEffect(() => {
    // Reload whenever the list entity changes (another client or an automation edited it).
    if (!st() || props.preview) return;
    void load();
  });
  const open = computed(() => items().filter((i) => i.status === "needs_action"));
  const done = computed(() => items().filter((i) => i.status === "completed"));
  const act = async (service: string, data: Record<string, unknown>) => {
    if (await callService("todo", service, { entity_id: props.entityId, ...data })) await load();
  };
  const add = () => {
    const v = draft().trim();
    if (!v) return;
    draft.set("");
    void act("add_item", { item: v });
  };
  const row = (item: () => TodoItem, index: () => number) => (
    <li class="group/item flex items-center gap-2 py-1">
      <Tip label={item().status === "completed" ? t("dashboards.widget.todo.mark_undone") : t("dashboards.widget.todo.mark_done")}>
        <Button
          size="sm"
          variant="ghost"
          isIconOnly
          aria-label={item().status === "completed" ? t("dashboards.widget.todo.mark_undone_named", { name: item().summary }) : t("dashboards.widget.todo.mark_done_named", { name: item().summary })}
          onPress={() => void act("update_item", { item: item().uid, status: item().status === "completed" ? "needs_action" : "completed" })}
        >
          <Icon icon={item().status === "completed" ? CircleCheck : Circle} size={16} class={item().status === "completed" ? "text-success" : "text-muted"} />
        </Button>
      </Tip>
      <div class="min-w-0 flex-1">
        <p class={["truncate text-sm", item().status === "completed" && "text-muted line-through"]}>{item().summary}</p>
        {(item().description || item().due) && <p class="truncate text-xs text-muted">{[dueText(item().due), item().description].filter(Boolean).join(" · ")}</p>}
      </div>
      {item().status === "needs_action" && index() > 0 && (
        <Tip label={t("dashboards.widget.todo.move_up")}>
          <Button
            size="sm"
            variant="ghost"
            isIconOnly
            aria-label={t("dashboards.widget.todo.move_up_named", { name: item().summary })}
            onPress={() => void act("move_item", { uid: item().uid, previous_uid: open()[index() - 2]?.uid ?? null })}
          >
            <Icon icon={ChevronUp} size={14} />
          </Button>
        </Tip>
      )}
      <Tip label={t("common.action.remove")}>
        <Button size="sm" variant="ghost" isIconOnly aria-label={t("dashboards.widget.todo.remove_named", { name: item().summary })} onPress={() => void act("remove_item", { item: item().uid })}>
          <Icon icon={Trash2} size={14} />
        </Button>
      </Tip>
    </li>
  );
  return (
    <div class="flex min-h-0 flex-1 flex-col gap-2">
      <form
        class="flex gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <Input
          variant={FIELD}
          class="min-w-0 flex-1"
          aria-label={t("dashboards.widget.todo.new_item")}
          placeholder={t("dashboards.widget.todo.add_placeholder")}
          autoComplete="off"
          value={() => draft()}
          onInput={(e) => draft.set(e.currentTarget.value)}
        />
        <Tip label={t("dashboards.widget.todo.add")}>
          <Button type="submit" size="sm" variant="secondary" isIconOnly aria-label={t("dashboards.widget.todo.add")}>
            <Icon icon={Plus} size={14} />
          </Button>
        </Tip>
      </form>
      <div class={["min-h-0 flex-1 overflow-y-auto", props.maxHeight]}>
        {() => (!items().length ? <p class="py-2 text-center text-xs text-muted">{t("dashboards.widget.todo.empty")}</p> : null)}
        <ul class="divide-y divide-separator">
          <For each={open()} by={(i) => i.uid}>
            {(item, index) => row(item, index)}
          </For>
        </ul>
        {() =>
          done().length ? (
            <div class="mt-2">
              <div class="flex items-center justify-between">
                <span class="text-xs font-medium uppercase tracking-wide text-muted">{t("dashboards.widget.todo.completed", { n: done().length })}</span>
                <Button size="sm" variant="ghost" onPress={() => void act("remove_completed_items", {})}>
                  <Icon icon={Eraser} size={12} />
                  {t("dashboards.widget.todo.clear")}
                </Button>
              </div>
              <ul class="divide-y divide-separator">
                <For each={done()} by={(i) => i.uid}>
                  {(item, index) => row(item, index)}
                </For>
              </ul>
            </div>
          ) : null
        }
      </div>
    </div>
  );
}

export function TodoWidget(props: WidgetProps) {
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="todo.list">
      <EntityTitle entityId={props.entityId} />
      <TodoList entityId={props.entityId} preview={props.preview} maxHeight={props.size === "large" ? "max-h-[13rem]" : "max-h-[6.5rem]"} />
    </WidgetFrame>
  );
}
