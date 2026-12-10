// i18n: strict
// Settings → Voice: one pipeline card with its test and benchmark panels.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { Gauge, Pencil, Star, Trash2, Volume2 } from "lucide";
import { attempt, isAdmin } from "../../api/store.ts";
import { voiceApi, type Pipeline, type Providers } from "../../api/voice.ts";
import { confirm } from "../../components/confirm.tsx";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";
import { engineLabel, providerName } from "./shared.ts";
import { TestPanel } from "./TestPanel.tsx";
import { BenchPanel } from "./Bench.tsx";

export function PipelineCard(props: { pipeline: Pipeline; providers: Providers | null; preferred: boolean; onEdit: () => void; onChanged: () => Promise<void> }) {
  const panel = signal<"none" | "test" | "bench">("none");
  const busy = signal(false);

  const setPreferred = async () => {
    await attempt(
      async () => {
        await voiceApi.setPreferred(props.pipeline.id);
        await props.onChanged();
      },
      t("voice.card.set_preferred_failed"),
      undefined,
      busy,
    );
  };

  const remove = async () => {
    const ok = await confirm({
      title: t("voice.card.delete_q", { name: props.pipeline.name }),
      body: t("voice.card.delete_body"),
    });
    if (!ok) return;
    await attempt(async () => {
      await voiceApi.deletePipeline(props.pipeline.id);
      await props.onChanged();
    }, t("voice.card.delete_failed"));
  };

  const toggle = (p: "test" | "bench") => panel.update((v) => (v === p ? "none" : p));

  return (
    <div class="rounded-xl border border-separator">
      <div class="flex flex-wrap items-start gap-3 p-3">
        <div class="min-w-[18rem] flex-1">
          <p class="flex items-center gap-2 font-medium">
            <span class="truncate">{props.pipeline.name}</span>
            {props.preferred && (
              <Chip size="sm" variant="soft" color="accent">
                <Icon icon={Star} size={11} />
                {t("voice.card.preferred")}
              </Chip>
            )}
            <Chip size="sm" variant="soft">
              {props.pipeline.language || t("voice.card.language_auto")}
            </Chip>
          </p>
          <div class="mt-1.5 grid gap-x-4 gap-y-0.5 text-xs text-muted sm:grid-cols-2">
            <span>
              <span class="text-foreground/80">{t("voice.card.stt")}</span>{" "}
              {props.pipeline.stt_engines.length ? props.pipeline.stt_engines.map((id) => providerName(props.providers, id)).join(" → ") : t("voice.card.stt_auto")}
            </span>
            <span>
              <span class="text-foreground/80">{t("voice.card.conversation")}</span> {engineLabel(props.pipeline.conversation_engine)}
            </span>
            <span>
              <span class="text-foreground/80">{t("voice.card.tts")}</span> {providerName(props.providers, props.pipeline.tts_engine)}
              {props.pipeline.tts_voice ? ` · ${props.pipeline.tts_voice}` : ""}
              {props.pipeline.tts_speaker ? ` (${props.pipeline.tts_speaker})` : ""}
            </span>
            <span>
              <span class="text-foreground/80">{t("voice.card.wake")}</span> {providerName(props.providers, props.pipeline.wake_word_engine)}
              {props.pipeline.wake_word_id ? ` · ${props.pipeline.wake_word_id}` : ""}
            </span>
          </div>
        </div>
        <div class="flex flex-wrap items-center gap-1">
          <Button size="sm" variant={panel() === "test" ? "secondary" : "ghost"} onPress={() => toggle("test")}>
            <Icon icon={Volume2} size={14} />
            {t("voice.card.test")}
          </Button>
          {isAdmin() && (
            <>
              <Button size="sm" variant={panel() === "bench" ? "secondary" : "ghost"} onPress={() => toggle("bench")}>
                <Icon icon={Gauge} size={14} />
                {t("voice.card.benchmark")}
              </Button>
              {!props.preferred && (
                <Button size="sm" variant="ghost" isPending={busy()} onPress={() => void setPreferred()}>
                  <Icon icon={Star} size={14} />
                  {t("voice.card.make_preferred")}
                </Button>
              )}
              <Tip label={t("voice.card.edit")}>
                <Button size="sm" variant="ghost" isIconOnly aria-label={t("voice.card.edit_named", { name: props.pipeline.name })} onPress={() => props.onEdit()}>
                  <Icon icon={Pencil} size={14} />
                </Button>
              </Tip>
              <Tip label={t("voice.card.delete")}>
                <Button size="sm" variant="ghost" isIconOnly aria-label={t("voice.card.delete_named", { name: props.pipeline.name })} onPress={() => void remove()}>
                  <Icon icon={Trash2} size={14} class="text-danger" />
                </Button>
              </Tip>
            </>
          )}
        </div>
      </div>
      {panel() === "test" && <TestPanel pipeline={props.pipeline} />}
      {panel() === "bench" && <BenchPanel pipeline={props.pipeline} />}
    </div>
  );
}
