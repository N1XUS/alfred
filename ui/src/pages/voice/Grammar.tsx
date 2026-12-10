// i18n: strict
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
import { count, dateTime } from "../../lib/format.ts";
import { t } from "../../lib/i18n.ts";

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
        toast.success(t("voice.grammar.regenerated"));
      },
      t("voice.grammar.regenerate_failed"),
      undefined,
      busy,
    );
  };

  return (
    <Panel>
      <SectionTitle
        title={t("voice.grammar.title")}
        icon={BookOpen}
        actions={
          <Button size="sm" variant="secondary" isPending={busy()} onPress={() => void regenerate()}>
            <Icon icon={RefreshCw} size={14} />
            {t("voice.grammar.regenerate")}
          </Button>
        }
      />
      <p class="mb-3 text-xs text-muted">{t("voice.grammar.hint")}</p>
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
                <span class="text-muted">{t("voice.grammar.language")}</span> {info()!.language}
              </span>
              <span>
                <span class="text-muted">{t("voice.grammar.sentences")}</span> <span class="tabular-nums">{count(info()!.sentences)}</span>
              </span>
              <span>
                <span class="text-muted">{t("voice.grammar.updated")}</span> {info()!.updated_at ? dateTime(info()!.updated_at) : t("common.time.never")}
              </span>
              <span class="min-w-0">
                <span class="text-muted">{t("voice.grammar.file")}</span>{" "}
                <code dir="ltr" class="break-all font-mono text-xs">
                  {info()!.path}
                </code>
              </span>
            </div>
            {info()!.preview && (
              <pre dir="ltr" class="max-h-64 overflow-auto rounded-xl bg-surface-secondary p-3 font-mono text-xs leading-relaxed">
                {info()!.preview}
              </pre>
            )}
          </div>
        )
      }
    </Panel>
  );
}
