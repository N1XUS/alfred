// Settings → Voice: closed-vocabulary grammar.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { toast } from "@rivetjs/ui/toast";
import { BookOpen, RefreshCw } from "lucide";
import { errorMessage } from "../../api/client.ts";
import { attempt } from "../../api/store.ts";
import { voiceApi, type GrammarInfo } from "../../api/voice.ts";
import { Loading, Panel, SectionTitle } from "../../components/common.tsx";
import { dateTime } from "../../lib/format.ts";

export function GrammarPanel() {
  const info = signal<GrammarInfo | null>(null);
  const error = signal("");
  const busy = signal(false);

  const load = async () => {
    try {
      info.set(await voiceApi.grammar());
      error.set("");
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load();
  });

  const regenerate = async () => {
    await attempt(
      async () => {
        info.set(await voiceApi.regenerateGrammar());
        error.set("");
        toast.success("Grammar regenerated");
      },
      "Could not regenerate the grammar",
      undefined,
      busy,
    );
  };

  return (
    <Panel>
      <SectionTitle
        title="Closed-vocabulary grammar"
        icon={BookOpen}
        actions={
          <Button size="sm" variant="secondary" isPending={busy()} onPress={() => void regenerate()}>
            <Icon icon={RefreshCw} size={14} />
            Regenerate
          </Button>
        }
      />
      <p class="mb-3 text-xs text-muted">
        Sentences built from your entities, areas and intents for sentence-restricted speech-to-text (wyoming-vosk). Regenerate after renaming devices or areas.
      </p>
      {() =>
        error() ? (
          <Alert status="warning">
            <Alert.Indicator />
            <Alert.Content>
              <Alert.Description>{error()}</Alert.Description>
            </Alert.Content>
          </Alert>
        ) : !info() ? (
          <Loading />
        ) : (
          <div class="flex flex-col gap-3">
            <div class="flex flex-wrap gap-x-5 gap-y-1 text-sm">
              <span>
                <span class="text-muted">Language:</span> {info()!.language}
              </span>
              <span>
                <span class="text-muted">Sentences:</span> <span class="tabular-nums">{info()!.sentences}</span>
              </span>
              <span>
                <span class="text-muted">Updated:</span> {info()!.updated_at ? dateTime(info()!.updated_at) : "never"}
              </span>
              <span class="min-w-0">
                <span class="text-muted">File:</span> <code class="break-all font-mono text-xs">{info()!.path}</code>
              </span>
            </div>
            {info()!.preview && (
              <pre class="max-h-64 overflow-auto rounded-xl bg-surface-secondary p-3 font-mono text-xs leading-relaxed">{info()!.preview}</pre>
            )}
          </div>
        )
      }
    </Panel>
  );
}
