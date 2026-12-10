// i18n: strict
// Settings → Voice: setup wizard (hardware + Wyoming discovery + presets), voice pipelines (create / edit /
// preferred), per-pipeline test (TTS, record, full run) and benchmark, satellite rooms, closed-vocabulary grammar.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { AudioLines, Mic, Plus } from "lucide";
import { errorMessage } from "../api/client.ts";
import { isAdmin } from "../api/store.ts";
import { voiceApi, type Pipeline, type Providers } from "../api/voice.ts";
import { Empty, LoadError, Loading, Panel, SectionTitle } from "../components/common.tsx";
import { SetupWizard } from "./voice/SetupWizard.tsx";
import { PipelineCard } from "./voice/PipelineCard.tsx";
import { PipelineEditor } from "./voice/PipelineEditor.tsx";
import { GrammarPanel } from "./voice/Grammar.tsx";
import { SatellitesPanel } from "./voice/Satellites.tsx";
import { t } from "../lib/i18n.ts";

export function VoiceSection() {
  const providers = signal<Providers | null>(null);
  const pipelines = signal<Pipeline[] | null>(null);
  const preferred = signal<string | null>(null);
  const loadError = signal("");
  const editorOpen = signal(false);
  const editing = signal<Pipeline | null>(null);

  const reload = async () => {
    try {
      const [prov, pl] = await Promise.all([voiceApi.providers(), voiceApi.pipelines()]);
      providers.set(prov);
      pipelines.set(pl.pipelines);
      preferred.set(pl.preferred);
      loadError.set("");
    } catch (err) {
      loadError.set(errorMessage(err));
    }
  };

  clientEffect(() => {
    void reload();
  });

  const openEditor = (p: Pipeline | null) => {
    editing.set(p);
    editorOpen.set(true);
  };

  return (
    <div class="flex flex-col gap-6">
      {isAdmin() && <SetupWizard onChanged={reload} />}

      <Panel>
        <SectionTitle
          title={t("voice.pipelines.title")}
          icon={AudioLines}
          count={pipelines()?.length}
          actions={
            isAdmin() ? (
              <Button size="sm" variant="secondary" isDisabled={!providers()} onPress={() => openEditor(null)}>
                <Icon icon={Plus} size={14} />
                {t("voice.pipelines.new")}
              </Button>
            ) : undefined
          }
        />
        {() =>
          loadError() ? (
            <LoadError message={loadError()} onRetry={() => void reload()} />
          ) : pipelines() === null ? (
            <Loading />
          ) : !pipelines()!.length ? (
            <Empty
              icon={Mic}
              title={t("voice.pipelines.empty_title")}
              description={isAdmin() ? t("voice.pipelines.empty_admin") : t("voice.pipelines.empty_member")}
            />
          ) : (
            <div class="flex flex-col gap-3">
              <For each={pipelines()!} by={(p) => p.id}>
                {(p) => (
                  <PipelineCard pipeline={p()} providers={providers()} preferred={preferred() === p().id} onEdit={() => openEditor(p())} onChanged={reload} />
                )}
              </For>
            </div>
          )
        }
        {!isAdmin() && <p class="mt-3 text-xs text-muted">{t("voice.pipelines.admin_only")}</p>}
      </Panel>

      {isAdmin() && <SatellitesPanel />}

      {isAdmin() && <GrammarPanel />}

      {isAdmin() && <PipelineEditor isOpen={editorOpen} pipeline={editing()} providers={providers()} onSaved={reload} />}
    </div>
  );
}
