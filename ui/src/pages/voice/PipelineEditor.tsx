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
import { ENGINE_LABEL, langMatches, providerName } from "./shared.ts";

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
    name.set(p?.name ?? "Voice assistant");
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
      toast.warning("Give the pipeline a name");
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
        toast.success(p ? "Pipeline saved" : "Pipeline created");
      },
      "Could not save the pipeline",
      undefined,
      saving,
    );
  };

  return (
    <FormDialog open={props.isOpen} title={props.pipeline ? `Edit “${props.pipeline.name}”` : "New voice pipeline"} size="lg" scroll="inside" pending={saving()} onSave={() => void save()}>
      <div class="flex flex-col gap-5">
        <div class="grid gap-4 sm:grid-cols-2">
          <TextField variant={FIELD} label="Name" value={name} isRequired />
          <TextField
            variant={FIELD}
            label="Language"
            value={language}
            placeholder="en"
            description={
              languages().length ? `Providers offer: ${languages().slice(0, 12).join(", ")}${languages().length > 12 ? "…" : ""}` : "e.g. en, de, en-US"
            }
          />
        </div>

        <div>
          <p class="mb-1 text-sm font-medium">Speech-to-text engines</p>
          <p class="mb-2 text-xs text-muted">
            Tried in order: a later engine is used when an earlier one is unavailable or below the confidence threshold. Empty = automatic.
          </p>
          {stt().length ? (
            <ol class="mb-2 flex flex-col gap-1.5">
              {stt().map((id, i) => (
                <li class="flex items-center gap-2 rounded-lg border border-separator px-2 py-1.5 text-sm">
                  <span class="w-5 text-center text-xs text-muted tabular-nums">{i + 1}</span>
                  <span class="min-w-0 flex-1 truncate">
                    {providerName(props.providers, id)}
                    {sttProviders().find((p) => p.entity_id === id)?.closed_vocabulary && <span class="ml-1.5 text-xs text-muted">(closed vocabulary)</span>}
                    {sttProviders().find((p) => p.entity_id === id)?.available === false && <span class="ml-1.5 text-xs text-warning">(unavailable)</span>}
                  </span>
                  <Tip label="Move up">
                    <Button size="sm" variant="ghost" isIconOnly aria-label="Move up" isDisabled={i === 0} onPress={() => move(i, -1)}>
                      <Icon icon={ArrowUp} size={14} />
                    </Button>
                  </Tip>
                  <Tip label="Move down">
                    <Button size="sm" variant="ghost" isIconOnly aria-label="Move down" isDisabled={i === stt().length - 1} onPress={() => move(i, 1)}>
                      <Icon icon={ArrowDown} size={14} />
                    </Button>
                  </Tip>
                  <Tip label="Remove">
                    <Button size="sm" variant="ghost" isIconOnly aria-label="Remove" onPress={() => stt.set(stt().filter((x) => x !== id))}>
                      <Icon icon={X} size={14} />
                    </Button>
                  </Tip>
                </li>
              ))}
            </ol>
          ) : (
            <p class="mb-2 rounded-lg border border-dashed border-separator px-3 py-2 text-xs text-muted">
              Automatic (first available engine for the language)
            </p>
          )}
          <div class="flex items-end gap-2">
            <div class="min-w-0 flex-1">
              <Pick
                variant={FIELD}
                fullWidth
                aria-label="Add a speech-to-text engine"
                items={[
                  { value: NONE, label: sttProviders().length ? "Add an engine…" : "No speech-to-text providers configured" },
                  ...sttProviders()
                    .filter((p) => !stt().includes(p.entity_id))
                    .map((p) => ({
                      value: p.entity_id,
                      label: `${p.name}${p.closed_vocabulary ? " (closed vocabulary)" : ""}${p.available ? "" : " (unavailable)"}`,
                    })),
                ]}
                value={sttToAdd}
              />
            </div>
            <Button variant="secondary" isDisabled={!sttToAdd()} onPress={addStt}>
              <Icon icon={Plus} size={14} />
              Add
            </Button>
          </div>
          <div class="mt-3 max-w-xs">
            <TextField
              variant={FIELD}
              label="Minimum confidence"
              value={minConfidence}
              inputMode="decimal"
              description="0–1; below it the next engine is tried. 0 = off."
            />
          </div>
        </div>

        <Pick
          variant={FIELD}
          fullWidth
          label="Conversation"
          items={[
            { value: "assistant", label: ENGINE_LABEL.assistant },
            { value: "intents", label: ENGINE_LABEL.intents },
          ]}
          value={conversation}
        />

        <div class="grid gap-4 sm:grid-cols-2">
          <Pick
            variant={FIELD}
            fullWidth
            label="Text-to-speech"
            items={[{ value: NONE, label: "None (no spoken reply)" }, ...(props.providers?.tts ?? []).map((p) => ({ value: p.entity_id, label: p.name }))]}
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
              label="Voice"
              items={[{ value: NONE, label: "Default for the language" }, ...voices().map((v) => ({ value: v.name, label: v.name }))]}
              value={ttsVoice}
              onChange={() => ttsSpeaker.set(NONE)}
            />
          )}
          {ttsEngine() && speakers().length > 0 && (
            <Pick
              variant={FIELD}
              fullWidth
              label="Speaker"
              items={[{ value: NONE, label: "Default" }, ...speakers().map((s) => ({ value: s, label: s }))]}
              value={ttsSpeaker}
            />
          )}
        </div>

        <div class="grid gap-4 sm:grid-cols-2">
          <Pick
            variant={FIELD}
            fullWidth
            label="Wake word engine"
            items={[{ value: NONE, label: "None" }, ...(props.providers?.wake ?? []).map((p) => ({ value: p.entity_id, label: p.name }))]}
            value={wakeEngine}
            onChange={() => wakeWord.set(NONE)}
          />
          {wakeEngine() && (
            <Pick
              variant={FIELD}
              fullWidth
              label="Wake word"
              items={[
                { value: NONE, label: "Default" },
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
