// i18n: strict
// Home glance: what Alfred did in the last 24 h (automation runs and actions people asked for in chat or over MCP
// that changed something), each with its reason and one-tap Undo, today's heating in one line, and automations the household keeps undoing ("Pause it",
// "Keep it", or tell Alfred what to change). Opening the card marks everything seen.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Separator } from "@rivetjs/ui/separator";
import { Spinner } from "@rivetjs/ui/spinner";
import { toast } from "@rivetjs/ui/toast";
import { BellRing, Car, Droplets, Flame, Hand, MessageCircle, Plug, Sparkles, Sprout, Undo2, Workflow } from "lucide";
import { Switch } from "@rivetjs/ui/switch";
import { TimeInput } from "../DateTimeInputs.tsx";
import { Pick } from "../Pick.tsx";
import { attempt, isAdmin } from "../../api/store.ts";
import {
  brief,
  keepFromBrief,
  markBriefSeen,
  pauseFromBrief,
  sendEveningNow,
  setEvening,
  undoBrief,
  type BriefAttention,
  type BriefEvening,
  type BriefItem,
} from "../../lib/brief.ts";
import { dayLabel, houseDay, timeOnly } from "../../lib/format.ts";
import { GlassCard } from "./Cards.tsx";
import { startDraft } from "./Composer.tsx";
import { t } from "../../lib/i18n.ts";
import { hubDeep } from "../../lib/hubDeep.ts";

/** "14:05" today, "Yesterday 14:05" otherwise (house time zone). */
const time = (iso: string) => {
  const day = houseDay(iso);
  return day === houseDay(Date.now()) ? timeOnly(iso) : t("home.brief.day_time", { day: dayLabel(day), time: timeOnly(iso) });
};

function ItemRow(props: { item: BriefItem }) {
  const busy = signal(false);
  const i = props.item;
  const undo = async () => {
    await attempt(
      async () => {
        await undoBrief(i.id);
        toast.success(t("home.brief.put_back"), { description: i.changes.length === 1 ? i.changes[0]!.name : t("home.brief.devices", { n: i.changes.length }) });
      },
      t("home.brief.undo_failed"),
      undefined,
      busy,
    );
  };
  const state = i.undone ? t("home.brief.undone") : i.reverted ? t("home.brief.reverted") : "";
  return (
    <li class="flex gap-2.5 py-2.5" data-new={i.new || undefined}>
      <Icon
        icon={i.by === "assistant" ? MessageCircle : i.by === "mcp" ? Plug : i.learned ? Sparkles : Workflow}
        size={16}
        class={["mt-0.5 shrink-0", i.learned ? "text-accent" : "text-muted"]}
        aria-label={i.by === "automation" ? (i.learned ? t("home.brief.by_learned") : t("home.brief.by_automation")) : t("home.brief.by_asked")}
      />
      <div class="min-w-0 flex-1">
        <p class={["text-sm leading-snug", state ? "text-muted line-through decoration-muted/50" : "text-foreground"]}>{hubDeep(i, "text")}</p>
        <p class="text-xs leading-snug text-muted">
          <span class="tabular-nums">{time(i.at)}</span> · {hubDeep(i, "why")}
          {i.learned ? <> · {t("home.brief.learned_note")}</> : null}
        </p>
        {state ? <p class="text-xs text-muted">{state}</p> : null}
      </div>
      <Show when={isAdmin() && i.can_undo && !i.reverted}>
        <Button size="sm" variant="ghost" class="shrink-0 rounded-full" isPending={busy()} aria-label={t("home.brief.undo_aria", { text: hubDeep(i, "text") })} onPress={() => void undo()}>
          <Icon icon={Undo2} size={14} />
          {t("common.action.undo")}
        </Button>
      </Show>
    </li>
  );
}

function AttentionRow(props: { a: BriefAttention; onClose: () => void }) {
  const busy = signal<"" | "pause" | "keep">("");
  const a = props.a;
  const run = async (what: "pause" | "keep") => {
    busy.set(what);
    const ok = await attempt(async () => {
      if (what === "pause") {
        await pauseFromBrief(a.automation);
        toast.success(t("home.brief.paused", { name: a.name }), { description: t("home.brief.paused_hint") });
      } else await keepFromBrief(a.automation);
      return true;
    }, t("home.brief.update_failed"));
    if (!ok) busy.set("");
  };
  return (
    <li class="home-brief__attention flex flex-col gap-2 rounded-2xl p-3">
      <div class="flex gap-2.5">
        <Icon icon={Hand} size={16} class="home-brief__icon mt-0.5 shrink-0" data-tone="warn" />
        <p class="text-sm leading-snug text-foreground">{hubDeep(a, "text")}</p>
      </div>
      <Show when={isAdmin()}>
        <div class="flex flex-wrap gap-2 ps-[26px]">
          <Button size="sm" variant="secondary" class="rounded-full" isPending={busy() === "pause"} isDisabled={busy() !== ""} onPress={() => void run("pause")}>
            {t("home.brief.pause")}
          </Button>
          <Button
            size="sm"
            variant="secondary"
            class="rounded-full"
            isDisabled={busy() !== ""}
            onPress={() => {
              props.onClose();
              startDraft(t("home.brief.change_draft", { name: a.name }));
            }}
          >
            {t("home.brief.tell_change")}
          </Button>
          <Button size="sm" variant="ghost" class="rounded-full" isPending={busy() === "keep"} isDisabled={busy() !== ""} onPress={() => void run("keep")}>
            {t("home.brief.keep")}
          </Button>
        </div>
      </Show>
    </li>
  );
}

/** Evening summary (admins): on/off, time, where it goes, and "Send now" with today's text as a preview. */
function EveningRow(props: { e: BriefEvening }) {
  const sending = signal(false);
  const save = (patch: { enabled?: boolean; at?: string; service?: string }) => attempt(() => setEvening(patch), t("home.evening.save_failed"));
  const sendNow = () =>
    attempt(
      async () => {
        const r = await sendEveningNow();
        if (r.sent) toast.success(t("home.evening.sent"), { description: r.message });
        else toast(t("home.evening.nothing"), { description: t("home.evening.nothing_hint") });
      },
      t("home.evening.send_failed"),
      undefined,
      sending,
    );
  return (
    <section class="mt-1 flex flex-col gap-3" aria-label={t("home.evening.title")}>
      <Separator />
      <div class="flex items-center gap-2.5">
        <Icon icon={BellRing} size={16} class="shrink-0 text-muted" />
        <Switch size="sm" isSelected={() => props.e.settings.enabled} onChange={(on: boolean) => void save({ enabled: on })} label={t("home.evening.title")} />
        <Show when={props.e.settings.enabled}>
          <TimeInput class="ms-auto w-[5.5rem]" aria-label={t("home.evening.send_at")} value={() => props.e.settings.at} onChange={(at) => at && void save({ at })} />
        </Show>
      </div>
      <Show when={props.e.settings.enabled}>
        <div class="flex flex-col gap-2 ps-[26px]">
          <Show when={props.e.targets.length > 1}>
            <Pick
              aria-label={t("home.evening.send_to")}
              items={props.e.targets.map((x) => ({ value: x.service, label: hubDeep(x, "name") }))}
              value={props.e.settings.service}
              onChange={(service) => void save({ service })}
            />
          </Show>
          <p class="text-xs leading-snug text-muted">
            {props.e.preview ? t("home.evening.tonight", { message: hubDeep(props.e.preview, "message") }) : t("home.evening.nothing_yet")}
          </p>
          <div>
            <Button size="sm" variant="ghost" class="rounded-full" isPending={sending()} isDisabled={!props.e.preview} onPress={() => void sendNow()}>
              {t("home.evening.send_now")}
            </Button>
          </div>
        </div>
      </Show>
    </section>
  );
}

export function BriefCard(props: { onClose: () => void }) {
  clientEffect(() => {
    void markBriefSeen();
  });
  return (
    <GlassCard label={t("home.brief.title")} title={t("home.brief.title")} subtitle={() => {
        const b = brief();
        return b ? hubDeep(b, "headline") : "";
      }} onClose={props.onClose}>
      {() => {
        const b = brief();
        if (!b)
          return (
            <p class="flex items-center gap-2 py-3 text-sm text-muted">
              <Spinner size="sm" />
              {t("common.status.loading")}
            </p>
          );
        return (
          <div class="flex flex-col gap-2">
            <Show when={b.attention.length > 0}>
              <ul class="flex flex-col gap-2 pt-1" aria-label={t("home.brief.needs_say")}>
                <For each={b.attention} by={(a) => a.automation}>
                  {(a) => <AttentionRow a={a()} onClose={props.onClose} />}
                </For>
              </ul>
            </Show>
            <Show when={!!b.heating}>
              <p class="flex gap-2.5 pt-1 text-sm leading-snug text-foreground">
                <Icon icon={Flame} size={16} class="home-brief__icon mt-0.5 shrink-0" data-tone="heat" />
                <span>
                  {hubDeep(b.heating!, "text")}
                  {b.heating!.adjustments > 0 ? <span class="text-muted"> {t("home.brief.adjustments", { n: b.heating!.adjustments })}</span> : null}
                </span>
              </p>
            </Show>
            <Show when={(b.moves?.moves.length ?? 0) > 0}>
              <ul class="flex flex-col gap-1.5 pt-1" aria-label={t("home.brief.moves")}>
                <For each={b.moves.moves} by={(m) => `${m.domain}:${m.subject}:${m.from}`}>
                  {(m) => (
                    <li class="flex gap-2.5 text-sm leading-snug">
                      <Icon icon={moveIcon(m().domain)} size={16} class="home-brief__icon mt-0.5 shrink-0" data-tone={m().domain === "heating" ? "heat" : undefined} />
                      <span class="min-w-0">
                        <span class="text-foreground">{hubDeep(m(), "summary")}</span>
                        <span class="block text-xs text-muted">{hubDeep(m(), "text")}</span>
                      </span>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
            {b.items.length ? (
              <ul class="flex flex-col divide-y divide-separator/60">
                <For each={b.items} by={(i) => `${i.id}:${i.undone ?? ""}:${i.reverted ?? ""}`}>
                  {(i) => <ItemRow item={i()} />}
                </For>
              </ul>
            ) : (
              <p class="py-2 text-sm text-muted">{t("home.brief.empty")}</p>
            )}
            <Show when={isAdmin() && !!b.evening}>
              <EveningRow e={b.evening} />
            </Show>
          </div>
        );
      }}
    </GlassCard>
  );
}

/** Icon for a smart move's feature. */
function moveIcon(domain: string) {
  return domain === "heating" ? Flame : domain === "ev" ? Car : domain === "irrigation" ? Droplets : domain === "mower" ? Sprout : Sparkles;
}
