// i18n: strict
// House check: what is not in order now (open doors, unlocked locks, lights on, …), each with its fix, and for
// admins when Alfred checks by itself, what it may fix without asking, and what is left out.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Disclosure } from "@rivetjs/ui/disclosure";
import { Switch } from "@rivetjs/ui/switch";
import { Separator } from "@rivetjs/ui/separator";
import { toast } from "@rivetjs/ui/toast";
import { BellRing, CircleCheck, CircleHelp, DoorOpen, EyeOff, Lightbulb, LockOpen, Play, Plug, RotateCcw, ShieldOff, Warehouse } from "lucide";
import { attempt, entityName } from "../../api/store.ts";
import { check, FIXABLE, fixFindings, refreshCheck, setCheck, type CheckFinding, type CheckKind, type CheckSettings } from "../../lib/allClear.ts";
import { errorMessage } from "../../api/client.ts";
import { t } from "../../lib/i18n.ts";
import { Tip } from "../Tip.tsx";
import { GlassCard } from "./Cards.tsx";

const ICONS: Record<CheckKind, typeof Plug> = {
  lock: LockOpen,
  cover: Warehouse,
  opening: DoorOpen,
  plug: Plug,
  light: Lightbulb,
  media: Play,
  alarm: ShieldOff,
  unavailable: CircleHelp,
};
const what = (f: CheckFinding) =>
  ({
    lock: () => t("home.check.what.lock"),
    cover: () => t("home.check.what.cover"),
    opening: () => t("home.check.what.opening"),
    plug: () => t("home.check.what.plug", { watts: f.watts ?? 0 }),
    light: () => t("home.check.what.light"),
    media: () => t("home.check.what.media"),
    alarm: () => t("home.check.what.alarm"),
    unavailable: () => t("home.check.what.unavailable"),
  })[f.kind]();
const action = (f: CheckFinding) => (f.kind === "lock" ? t("home.check.do.lock") : f.kind === "cover" ? t("home.check.do.cover") : t("home.check.do.off"));
const KIND_LABEL: Record<(typeof FIXABLE)[number], () => string> = {
  lock: () => t("home.check.kind.lock"),
  cover: () => t("home.check.kind.cover"),
  plug: () => t("home.check.kind.plug"),
  light: () => t("home.check.kind.light"),
  media: () => t("home.check.kind.media"),
};

const save = (patch: Partial<CheckSettings>) => attempt(() => setCheck(patch), t("home.check.save_failed"));

/** Fix and say what did not work. */
const fix = (list: CheckFinding[], busy: ReturnType<typeof signal<boolean>>) =>
  attempt(
    async () => {
      const r = await fixFindings(list);
      if (r.failed.length) toast.danger(t("home.check.failed", { names: r.failed.map((f) => f.name).join(", ") }));
      else if (r.fixed.length) toast.success(t("home.check.done"));
    },
    t("home.check.fix_failed"),
    undefined,
    busy,
  );

function FindingRow(props: { f: CheckFinding }) {
  const busy = signal(false);
  const f = () => props.f;
  return (
    <li class="flex items-center gap-2.5 py-2">
      <Icon icon={ICONS[f().kind]} size={16} class="home-row__icon shrink-0" data-tone={f().kind === "alarm" ? undefined : "warn"} />
      <div class="min-w-0 flex-1">
        <p class="truncate text-sm text-foreground">{f().name}</p>
        <p class="truncate text-xs text-muted">{[what(f()), f().area].filter(Boolean).join(" · ")}</p>
      </div>
      <Show when={!!check()?.settings}>
        <Tip label={t("home.check.leave_out")}>
          <Button
            size="sm"
            variant="ghost"
            isIconOnly
            aria-label={`${t("home.check.leave_out")}: ${f().name}`}
            onPress={() => void save({ exclude: [...(check()?.settings?.exclude ?? []), f().entity_id] })}
          >
            <Icon icon={EyeOff} size={14} />
          </Button>
        </Tip>
      </Show>
      <Show when={!!f().fix}>
        <Button size="sm" variant="secondary" class="shrink-0 rounded-full" isPending={busy()} aria-label={`${action(f())}: ${f().name}`} onPress={() => void fix([f()], busy)}>
          {action(f())}
        </Button>
      </Show>
    </li>
  );
}

function SettingsRows(props: { s: () => CheckSettings }) {
  const s = props.s;
  const toggleKind = (k: string, on: boolean) => void save({ auto_fix: on ? [...s().auto_fix, k] : s().auto_fix.filter((x) => x !== k) });
  return (
    <section class="mt-1 flex flex-col gap-2.5" aria-label={t("home.check.auto_title")}>
      <Separator class="mb-0.5" />
      <p class="flex items-center gap-2.5 text-sm text-foreground">
        <Icon icon={BellRing} size={16} class="shrink-0 text-muted" />
        {t("home.check.auto_title")}
      </p>
      <div class="flex flex-col gap-2.5 ps-[26px]">
        <p class="text-xs leading-snug text-muted">{t("home.check.auto_hint")}</p>
        <Switch size="sm" isSelected={() => s().away} onChange={(on: boolean) => void save({ away: on })} label={t("home.check.when_away")} />
        <Switch size="sm" isSelected={() => s().sleeping} onChange={(on: boolean) => void save({ sleeping: on })} label={t("home.check.when_sleeping")} />
        <Show when={s().away || s().sleeping}>
          <Disclosure>
            <Disclosure.Heading>
              <Button slot="trigger" size="sm" variant="ghost" class="-mx-2 w-[calc(100%+1rem)] justify-between font-normal">
                {t("home.check.fix_title")}
                <Disclosure.Indicator />
              </Button>
            </Disclosure.Heading>
            <Disclosure.Content>
              <Disclosure.Body class="flex flex-col gap-2.5 pt-1">
                <p class="text-xs leading-snug text-muted">{t("home.check.fix_hint")}</p>
                {FIXABLE.map((k) => (
                  <Switch size="sm" isSelected={() => s().auto_fix.includes(k)} onChange={(on: boolean) => toggleKind(k, on)} label={KIND_LABEL[k]()} />
                ))}
              </Disclosure.Body>
            </Disclosure.Content>
          </Disclosure>
        </Show>
        <Show when={s().exclude.length > 0}>
          <div>
            <p class="text-xs text-muted">{t("home.check.left_out")}</p>
            <ul>
              <For each={s().exclude} by={(id) => id}>
                {(id) => {
                  const name = () => entityName(id());
                  return (
                    <li class="flex items-center gap-2 text-sm text-foreground">
                      <span class="min-w-0 flex-1 truncate">{name()}</span>
                      <Button
                        size="sm"
                        variant="ghost"
                        isIconOnly
                        aria-label={t("home.check.check_again", { name: name() })}
                        onPress={() => void save({ exclude: s().exclude.filter((x) => x !== id()) })}
                      >
                        <Icon icon={RotateCcw} size={14} />
                      </Button>
                    </li>
                  );
                }}
              </For>
            </ul>
          </div>
        </Show>
      </div>
    </section>
  );
}

export function CheckCard(props: { onClose: () => void }) {
  const busy = signal(false);
  const error = signal("");
  clientEffect(() => {
    void refreshCheck().catch((e) => error.set(errorMessage(e)));
  });
  const fixable = () => check()?.findings.filter((f) => f.fix) ?? [];
  return (
    <GlassCard label={t("home.check.title")} title={t("home.check.title")} onClose={props.onClose}>
      <Show when={!check() && !!error()}>
        <p class="py-2 text-sm text-muted">{`${t("home.check.load_failed")}: ${error()}`}</p>
      </Show>
      <Show when={!!check()?.all_clear}>
        <p class="flex items-center gap-2.5 py-2 text-sm text-foreground">
          <Icon icon={CircleCheck} size={16} class="shrink-0 text-success" />
          {t("home.check.ok")}
        </p>
      </Show>
      <ul class="flex flex-col divide-y divide-separator/60">
        <For each={check()?.findings ?? []} by={(f) => f.entity_id}>
          {(f) => <FindingRow f={f()} />}
        </For>
      </ul>
      <Show when={fixable().length > 1}>
        <div class="pb-2 pt-1">
          <Button size="sm" class="rounded-full" isPending={busy()} onPress={() => void fix(fixable(), busy)}>
            {t("home.check.fix_all")}
          </Button>
        </div>
      </Show>
      <Show when={!!check()?.settings}>
        <SettingsRows s={() => check()!.settings!} />
      </Show>
    </GlassCard>
  );
}
