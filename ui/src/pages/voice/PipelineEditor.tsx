// i18n: strict
// Settings → Voice: create / edit a voice pipeline.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Pick } from "../../components/Pick.tsx";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { ArrowDown, ArrowUp, Plus, X } from "lucide";
import { attempt } from "../../api/store.ts";
import { voiceApi, type ConversationEngine, type Pipeline, type PipelineInput, type Provider, type Providers } from "../../api/voice.ts";
import { FIELD, FormDialog } from "../../components/common.tsx";
import { Tip } from "../../components/Tip.tsx";
import { t } from "../../lib/i18n.ts";
import { engineLabel, langMatches, providerName } from "./shared.ts";

const NONE = "";

export function PipelineEditor(props: {
  isOpen: ReturnType<typeof signal<boolean>>;
  pipeline: Pipeline | null;
  providers: Providers | null;
  onSaved: () => Promise<void>;
}) {
  const name = signal("");
  const language = signal("en");
  const stt = signal<string[]>([]);
  const sttToAdd = signal(NONE);
  const minConfidence = signal("0");
  const conversation = signal<string>("assistant");
  const ttsEngine = signal(NONE);
  const ttsVoice = signal(NONE);
  const ttsSpeaker = signal(NONE);
  const wakeEngine = signal(NONE);
  const wakeWord = signal(NONE);
  const saving = signal(false);

  // Fill the form each time the dialog opens.
  clientEffect(() => {
    if (!props.isOpen()) return;
    const p = untrack(() => props.pipeline);
    name.set(p?.name ?? untrack(() => t("voice.editor.default_name")));
    language.set(p?.language ?? (navigator.language || "en").split("-")[0]);
    stt.set(p?.stt_engines ?? []);
    sttToAdd.set(NONE);
    minConfidence.set(String(p?.stt_min_confidence ?? 0));
    conversation.set(p?.conversation_engine ?? "assistant");
    ttsEngine.set(p?.tts_engine ?? NONE);
    ttsVoice.set(p?.tts_voice ?? NONE);
    ttsSpeaker.set(p?.tts_speaker ?? NONE);
    wakeEngine.set(p?.wake_word_engine ?? NONE);
    wakeWord.set(p?.wake_word_id ?? NONE);
  });

  const sttProviders = computed(() => props.providers?.stt ?? []);
  const ttsProvider = computed<Provider | undefined>(() => props.providers?.tts.find((p) => p.entity_id === ttsEngine()));
  const wakeProvider = computed<Provider | undefined>(() => props.providers?.wake.find((p) => p.entity_id === wakeEngine()));
  const voices = computed(() => (ttsProvider()?.voices ?? []).filter((v) => !v.languages.length || v.languages.some((l) => langMatches(l, language()))));
  const speakers = computed(() => ttsProvider()?.voices.find((v) => v.name === ttsVoice())?.speakers ?? []);
  const wakeModels = computed(() => wakeProvider()?.models ?? []);
  const languages = computed(() => {
    const set = new Set<string>();
    for (const p of [...(props.providers?.stt ?? []), ...(props.providers?.tts ?? [])]) for (const l of p.languages) set.add(l);
    return [...set].sort();
  });

  /** A provider's name with its "(closed vocabulary)" / "(unavailable)" marks. */
  const sttLabel = (p: Provider) =>
    [p.name, p.closed_vocabulary ? t("voice.editor.closed_vocab") : "", p.available ? "" : t("voice.editor.unavailable")].filter(Boolean).join(" ");

  const addStt = () => {
    const id = sttToAdd();
    if (id && !stt().includes(id)) stt.set([...stt(), id]);
    sttToAdd.set(NONE);
  };
  const move = (i: number, d: -1 | 1) => {
    const l = [...stt()];
    const j = i + d;
    if (j < 0 || j >= l.length) return;
    [l[i], l[j]] = [l[j], l[i]];
    stt.set(l);
  };

  const save = async () => {
    if (!name().trim()) {
      toast.warning(t("voice.editor.name_required"));
      return;
    }
    const conf = Number(minConfidence());
    const body: PipelineInput = {
      name: name().trim(),
      language: language().trim(),
      stt_engines: stt(),
      stt_min_confidence: Number.isFinite(conf) ? Math.max(0, Math.min(1, conf)) : 0,
      conversation_engine: conversation() as ConversationEngine,
      tts_engine: ttsEngine() || null,
      tts_voice: (ttsEngine() && ttsVoice()) || null,
      tts_speaker: (ttsEngine() && ttsVoice() && ttsSpeaker()) || null,
      wake_word_engine: wakeEngine() || null,
      wake_word_id: (wakeEngine() && wakeWord()) || null,
    };
    await attempt(
      async () => {
        const p = props.pipeline;
        if (p) await voiceApi.savePipeline({ ...body, id: p.id });
        else await voiceApi.createPipeline(body);
        await props.onSaved();
        props.isOpen.set(false);
        toast.success(p ? t("voice.editor.saved") : t("voice.editor.created"));
      },
      t("voice.editor.save_failed"),
      undefined,
      saving,
    );
  };

  return (
    <FormDialog
      open={props.isOpen}
      title={props.pipeline ? t("voice.editor.edit_title", { name: props.pipeline.name }) : t("voice.editor.new_title")}
      size="lg"
      scroll="inside"
      pending={saving()}
      onSave={() => void save()}
    >
      <div class="flex flex-col gap-5">
        <div class="grid gap-4 sm:grid-cols-2">
          <TextField variant={FIELD} label={t("voice.editor.name")} value={name} isRequired />
          <TextField
            variant={FIELD}
            label={t("voice.editor.language")}
            value={language}
            placeholder="en"
            description={
              languages().length
                ? t("voice.editor.providers_offer", { list: languages().slice(0, 12).join(", ") + (languages().length > 12 ? "…" : "") })
                : t("voice.editor.language_example")
            }
          />
        </div>

        <div>
          <p class="mb-1 text-sm font-medium">{t("voice.editor.stt_title")}</p>
          <p class="mb-2 text-xs text-muted">{t("voice.editor.stt_hint")}</p>
          {stt().length ? (
            <ol class="mb-2 flex flex-col gap-1.5">
              {stt().map((id, i) => (
                <li class="flex items-center gap-2 rounded-lg border border-separator px-2 py-1.5 text-sm">
                  <span class="w-5 text-center text-xs text-muted tabular-nums">{i + 1}</span>
                  <span class="min-w-0 flex-1 truncate">
                    {providerName(props.providers, id)}
                    {sttProviders().find((p) => p.entity_id === id)?.closed_vocabulary && <span class="ms-1.5 text-xs text-muted">{t("voice.editor.closed_vocab")}</span>}
                    {sttProviders().find((p) => p.entity_id === id)?.available === false && <span class="ms-1.5 text-xs text-warning">{t("voice.editor.unavailable")}</span>}
                  </span>
                  <Tip label={t("voice.editor.move_up")}>
                    <Button size="sm" variant="ghost" isIconOnly aria-label={t("voice.editor.move_up")} isDisabled={i === 0} onPress={() => move(i, -1)}>
                      <Icon icon={ArrowUp} size={14} />
                    </Button>
                  </Tip>
                  <Tip label={t("voice.editor.move_down")}>
                    <Button size="sm" variant="ghost" isIconOnly aria-label={t("voice.editor.move_down")} isDisabled={i === stt().length - 1} onPress={() => move(i, 1)}>
                      <Icon icon={ArrowDown} size={14} />
                    </Button>
                  </Tip>
                  <Tip label={t("common.action.remove")}>
                    <Button size="sm" variant="ghost" isIconOnly aria-label={t("common.action.remove")} onPress={() => stt.set(stt().filter((x) => x !== id))}>
                      <Icon icon={X} size={14} />
                    </Button>
                  </Tip>
                </li>
              ))}
            </ol>
          ) : (
            <p class="mb-2 rounded-lg border border-dashed border-separator px-3 py-2 text-xs text-muted">{t("voice.editor.stt_auto")}</p>
          )}
          <div class="flex items-end gap-2">
            <div class="min-w-0 flex-1">
              <Pick
                variant={FIELD}
                fullWidth
                aria-label={t("voice.editor.add_stt")}
                items={[
                  { value: NONE, label: sttProviders().length ? t("voice.editor.add_engine") : t("voice.editor.no_stt") },
                  ...sttProviders()
                    .filter((p) => !stt().includes(p.entity_id))
                    .map((p) => ({ value: p.entity_id, label: sttLabel(p) })),
                ]}
                value={sttToAdd}
              />
            </div>
            <Button variant="secondary" isDisabled={!sttToAdd()} onPress={addStt}>
              <Icon icon={Plus} size={14} />
              {t("common.action.add")}
            </Button>
          </div>
          <div class="mt-3 max-w-xs">
            <TextField
              variant={FIELD}
              label={t("voice.editor.min_confidence")}
              value={minConfidence}
              inputMode="decimal"
              description={t("voice.editor.min_confidence_hint")}
            />
          </div>
        </div>

        <Pick
          variant={FIELD}
          fullWidth
          label={t("voice.editor.conversation")}
          items={[
            { value: "assistant", label: engineLabel("assistant") },
            { value: "intents", label: engineLabel("intents") },
          ]}
          value={conversation}
        />

        <div class="grid gap-4 sm:grid-cols-2">
          <Pick
            variant={FIELD}
            fullWidth
            label={t("voice.editor.tts")}
            items={[{ value: NONE, label: t("voice.editor.tts_none") }, ...(props.providers?.tts ?? []).map((p) => ({ value: p.entity_id, label: p.name }))]}
            value={ttsEngine}
            onChange={() => {
              ttsVoice.set(NONE);
              ttsSpeaker.set(NONE);
            }}
          />
          {ttsEngine() && (
            <Pick
              variant={FIELD}
              fullWidth
              label={t("voice.editor.voice")}
              items={[{ value: NONE, label: t("voice.editor.voice_default") }, ...voices().map((v) => ({ value: v.name, label: v.name }))]}
              value={ttsVoice}
              onChange={() => ttsSpeaker.set(NONE)}
            />
          )}
          {ttsEngine() && speakers().length > 0 && (
            <Pick
              variant={FIELD}
              fullWidth
              label={t("voice.editor.speaker")}
              items={[{ value: NONE, label: t("voice.editor.default") }, ...speakers().map((s) => ({ value: s, label: s }))]}
              value={ttsSpeaker}
            />
          )}
        </div>

        <div class="grid gap-4 sm:grid-cols-2">
          <Pick
            variant={FIELD}
            fullWidth
            label={t("voice.editor.wake_engine")}
            items={[{ value: NONE, label: t("voice.provider.none") }, ...(props.providers?.wake ?? []).map((p) => ({ value: p.entity_id, label: p.name }))]}
            value={wakeEngine}
            onChange={() => wakeWord.set(NONE)}
          />
          {wakeEngine() && (
            <Pick
              variant={FIELD}
              fullWidth
              label={t("voice.editor.wake_word")}
              items={[
                { value: NONE, label: t("voice.editor.default") },
                ...wakeModels().map((m) => ({ value: m.name, label: m.phrase ? `${m.phrase} (${m.name})` : m.name })),
              ]}
              value={wakeWord}
            />
          )}
        </div>
      </div>
    </FormDialog>
  );
}
