// i18n: strict
// "Heated rooms are not on your plan": shown while the hub reports the repair `heating:plan` (admins). The dialog picks
// the plan room each heating zone heats (heating.check_plan → heating.match_rooms); the assistant can do the same.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack, type Signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { Skeleton } from "@rivetjs/ui/skeleton";
import { Heater, MessageCircle, X } from "lucide";
import { api } from "../../api/client.ts";
import { checkHeatingPlan, refreshHeating, type PlanCheck } from "../../api/heating.ts";
import { attempt, callService, chatAllowed, isAdmin } from "../../api/store.ts";
import { navigate, route } from "../../router.ts";
import { ask } from "../../lib/chat.ts";
import { hubText, t } from "../../lib/i18n.ts";
import { refreshRepairs, repairs } from "../../lib/repairs.ts";
import { onHubEvent } from "../live.tsx";
import { Pick } from "../Pick.tsx";
import { Tip } from "../Tip.tsx";
import { roomOptions, suggestedMatches } from "./heatingMatch.ts";

/** `glass`: the floating chip of the Home page; otherwise a line above the house. */
export function HeatingMatch(props: { glass?: boolean }) {
  const open = signal(false);
  const issue = computed(() => (isAdmin() ? (repairs()?.issues.find((i) => i.id === "heating:plan") ?? null) : null));
  clientEffect(() => {
    if (isAdmin()) void refreshRepairs();
  });
  onHubEvent("house_updated", () => {
    if (isAdmin()) void refreshRepairs();
  });
  // The repair's fix link (Settings, notifications) opens the dialog.
  clientEffect(() => {
    if (props.glass || !route().query.get("match") || !isAdmin()) return;
    navigate("/heating", { replace: true });
    open.set(true);
  });
  const hide = () => attempt(async () => repairs.set(await api.ignoreRepair("heating:plan")), t("home.match.hide_failed"));
  return (
    <>
      {() => {
        const i = issue();
        if (!i) return null;
        return untrack(() => (
          <div
            class={
              props.glass
                ? "glass-chip flex w-fit max-w-full items-center gap-2 rounded-3xl py-1 ps-3 pe-1 text-sm max-sm:gap-1 max-sm:text-xs"
                : "flex items-center gap-2 rounded-2xl border border-separator bg-surface py-2 ps-4 pe-2 text-sm"
            }
            role="status"
          >
            <Icon icon={Heater} size={16} class={props.glass ? "shrink-0 text-warning max-sm:hidden" : "shrink-0 text-warning"} />
            <span class="min-w-0 flex-1 text-foreground" title={hubText(i, "description")}>
              {hubText(i, "title")}
            </span>
            <Button size="sm" variant="secondary" class="shrink-0 rounded-full" onPress={() => open.set(true)}>
              {t("home.match.action")}
            </Button>
            <Tip label={t("home.match.hide")}>
              <Button size="sm" variant="ghost" isIconOnly class="shrink-0 rounded-full" aria-label={t("home.match.hide")} onPress={() => void hide()}>
                <Icon icon={X} size={14} />
              </Button>
            </Tip>
          </div>
        ));
      }}
      <Modal.Content isOpen={open} size="md">
        <Modal.Header>{t("home.match.title")}</Modal.Header>
        {() => (open() ? untrack(() => <MatchForm onClose={() => open.set(false)} />) : null)}
      </Modal.Content>
    </>
  );
}

function MatchForm(props: { onClose: () => void }) {
  const check = signal<PlanCheck | null>(null);
  /** Zone id → plan room id ("" = leave it off the plan). */
  const picked = signal<Record<string, string>>({});
  const failed = signal(false);
  const saving = signal(false);
  clientEffect(() => {
    void attempt(checkHeatingPlan, t("home.match.load_failed")).then((c) => {
      if (!c) return void failed.set(true);
      picked.set(suggestedMatches(c));
      check.set(c);
    });
  });
  const matches = computed(() =>
    Object.entries(picked())
      .filter(([, room]) => room)
      .map(([zone, room]) => ({ zone, room })),
  );
  const save = async () => {
    saving.set(true);
    const ok = await callService("heating", "match_rooms", { matches: matches() });
    if (ok) {
      await Promise.all([refreshHeating(), refreshRepairs()]);
      props.onClose();
    }
    saving.set(false);
  };
  const askAlfred = () => {
    props.onClose();
    navigate("/");
    void ask(t("home.match.ask_text"));
  };
  return (
    <>
      <Modal.Body class="flex flex-col gap-4">
        <p class="text-sm text-muted">{t("home.match.lead")}</p>
        {() => {
          const c = check();
          if (!c) return failed() ? null : <Skeleton class="h-40 w-full rounded-2xl" />;
          if (!c.off_plan.length) return <p class="text-sm text-foreground">{t("home.match.none")}</p>;
          return untrack(() => (
            <>
              {c.off_plan.some((z) => z.demo) && <p class="rounded-2xl bg-warning/10 px-3 py-2 text-sm text-foreground">{t("home.match.demo")}</p>}
              <ul class="flex flex-col gap-3">
                {c.off_plan.map((z) => (
                  <MatchRow check={c} zone={z} picked={picked} />
                ))}
              </ul>
            </>
          ));
        }}
      </Modal.Body>
      <Modal.Footer class="flex-wrap">
        {chatAllowed() && (
          <Button variant="ghost" class="me-auto max-sm:w-full" onPress={askAlfred}>
            <Icon icon={MessageCircle} size={14} />
            {t("home.match.ask")}
          </Button>
        )}
        <Button slot="close" variant="tertiary">
          {t("common.action.cancel")}
        </Button>
        <Button isDisabled={!matches().length} isPending={saving()} onPress={() => void save()}>
          {t("common.action.save")}
        </Button>
      </Modal.Footer>
    </>
  );
}

function MatchRow(props: { check: PlanCheck; zone: PlanCheck["off_plan"][number]; picked: Signal<Record<string, string>> }) {
  const { check, zone, picked } = props;
  // Compared by id: the picker is rebuilt only when another row takes or frees a room, so a pick here keeps the focus.
  const free = computed(() =>
    roomOptions(check, picked(), zone.zone)
      .map((r) => r.id)
      .join("\n"),
  );
  const shares = computed(() => check.rooms.find((r) => r.id === picked()[zone.zone])?.shares_area_with ?? []);
  return (
    <li class="grid grid-cols-1 items-center gap-1 sm:grid-cols-2 sm:gap-3">
      <span class="min-w-0 truncate text-sm font-medium text-foreground">{zone.name}</span>
      {() => {
        const ids = free().split("\n");
        return untrack(() => (
          <Pick
            aria-label={t("home.match.room_for", { name: zone.name })}
            items={[
              { value: "", label: t("home.match.not_on_plan") },
              ...check.rooms.filter((r) => ids.includes(r.id)).map((r) => ({ value: r.id, label: `${r.name} · ${r.floor}` })),
            ]}
            value={picked()[zone.zone] ?? ""}
            onChange={(v) => picked.update((p) => ({ ...p, [zone.zone]: v }))}
          />
        ));
      }}
      {() => (shares().length ? <p class="text-xs text-muted sm:col-start-2">{t("home.match.shared", { rooms: shares().join(", ") })}</p> : null)}
    </li>
  );
}
