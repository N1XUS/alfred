// i18n: strict
// Settings → Voice: voice commands on the hub itself. One button downloads the speech engine and turns it on;
// afterwards the same card has a try-out, the names the engine cannot hear, the language and the off switch.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { ProgressBar } from "@rivetjs/ui/progress-bar";
import { Separator } from "@rivetjs/ui/separator";
import { TextField } from "@rivetjs/ui/textfield";
import { toast } from "@rivetjs/ui/toast";
import { Download, Mic, MicVocal, Power, ShieldCheck, Square, Trash2 } from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { attempt, registry, upsertRegistry } from "../../api/store.ts";
import { voiceApi, type SpeechEngine, type Unheard } from "../../api/voice.ts";
import { confirm } from "../../components/confirm.tsx";
import { FIELD, LoadError, Loading, Panel } from "../../components/common.tsx";
import { Pick } from "../../components/Pick.tsx";
import { bytes, count } from "../../lib/format.ts";
import { hubText, locale, localeInfo, t } from "../../lib/i18n.ts";
import { micSupport, playTts, startVoiceRun, stopPlayback, type VoiceRun, type VoiceRunResult } from "../../lib/voice.ts";
import { quoted } from "./shared.ts";

/** Between two looks at the hub: while it works on something, and otherwise (renamed devices, a crash). */
const POLL_BUSY_MS = 700;
const POLL_MS = 10_000;

export function CommandsCard(props: { onChanged: () => Promise<void> }) {
  const st = signal<SpeechEngine | null>(null);
  const loadError = signal("");
  const language = signal("");
  const sending = signal(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let gone = false;

  const show = (s: SpeechEngine) => {
    const was = untrack(st);
    st.set(s);
    loadError.set("");
    if (!untrack(language)) language.set(s.language ?? (s.languages.some((l) => l.code === locale()) ? locale() : "en"));
    // The download takes a while, so the person may be looking elsewhere on the page by now.
    if (was?.busy && !s.busy && s.error) toast.danger(t("voice.cmd.failed"), { description: hubText(s.error, "text"), timeout: 10_000 });
    if (was && was.phase !== s.phase && !s.busy) void props.onChanged();
  };
  const poll = async () => {
    clearTimeout(timer);
    try {
      show(await voiceApi.engine());
    } catch (err) {
      if (!untrack(st)) loadError.set(errorMessage(err));
    }
    clearTimeout(timer);
    if (!gone) timer = setTimeout(() => void poll(), untrack(st)?.busy || untrack(st)?.phase === "starting" ? POLL_BUSY_MS : POLL_MS);
  };
  clientEffect(() => {
    untrack(() => void poll());
    return () => {
      gone = true;
      clearTimeout(timer);
    };
  });

  const act = (fn: () => Promise<SpeechEngine>) =>
    attempt(
      async () => {
        show(await fn());
        await poll();
      },
      t("voice.cmd.failed"),
      undefined,
      sending,
    );
  const enable = () => act(() => voiceApi.enableEngine(language()));
  const disable = async (remove: boolean) => {
    if (remove && !(await confirm({ title: t("voice.cmd.remove_q"), body: t("voice.cmd.remove_body"), confirmLabel: t("voice.cmd.remove") }))) return;
    await act(() => voiceApi.disableEngine(remove));
  };

  const chosen = computed(() => st()?.languages.find((l) => l.code === language()));
  const ready = computed(() => st()?.phase === "ready");
  const working = computed(() => !!st() && (st()!.busy || st()!.phase === "starting"));
  const percent = computed(() => {
    const p = st()?.progress;
    return p?.total ? Math.min(100, Math.round((p.done / p.total) * 100)) : 0;
  });
  const languagePick = () => (
    <Pick
      class="w-full sm:w-64"
      label={t("voice.cmd.language")}
      value={language}
      isDisabled={working() || sending()}
      items={(st()?.languages ?? []).map((l) => ({ value: l.code, label: localeInfo(l.code).name }))}
    />
  );
  const downloadNote = () =>
    chosen()?.download_bytes
      ? t("voice.cmd.size", { download: bytes(chosen()!.download_bytes), disk: bytes(chosen()!.disk_bytes), memory: bytes(chosen()!.memory_mb * 1024 * 1024) })
      : t("voice.cmd.size_none", { memory: bytes((chosen()?.memory_mb ?? 0) * 1024 * 1024) });

  return (
    <Panel
      title={t("voice.cmd.title")}
      icon={MicVocal}
      actions={
        ready() ? (
          <Chip size="sm" variant="soft" color="success">
            {t("voice.cmd.on")}
          </Chip>
        ) : undefined
      }
    >
      {() =>
        loadError() ? (
          <LoadError message={loadError()} onRetry={() => void poll()} />
        ) : !st() ? (
          <Loading />
        ) : !st()!.available ? (
          <p class="text-sm text-muted">
            {st()!.unavailable ? hubText(st()!.unavailable!, "text") : ""} {t("voice.cmd.unavailable_hint")}
          </p>
        ) : (
          <div class="flex flex-col gap-4">
            {!ready() && <p class="text-sm text-muted">{t("voice.cmd.intro")}</p>}

            {st()!.error && !working() && (
              <Alert status="danger">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Description>{hubText(st()!.error!, "text")}</Alert.Description>
                </Alert.Content>
              </Alert>
            )}

            {working() ? (
              <div class="flex flex-col gap-3">
                <ProgressBar
                  aria-label={t("voice.cmd.title")}
                  value={percent()}
                  isIndeterminate={st()!.phase !== "downloading"}
                >
                  <div class="mb-1 flex items-baseline justify-between gap-3 text-sm">
                    <span role="status">{t(`voice.cmd.phase_${st()!.phase === "downloading" || st()!.phase === "unpacking" ? st()!.phase : "starting"}`)}</span>
                    {st()!.phase === "downloading" && (
                      <span class="tabular-nums text-muted">{t("voice.cmd.progress", { done: bytes(st()!.progress.done), total: bytes(st()!.progress.total) })}</span>
                    )}
                  </div>
                  <ProgressBar.Track>
                    <ProgressBar.Fill />
                  </ProgressBar.Track>
                </ProgressBar>
                {st()!.busy && (
                  <div>
                    <Button variant="secondary" isPending={sending()} onPress={() => void act(() => voiceApi.cancelEngine())}>
                      {t("common.action.cancel")}
                    </Button>
                  </div>
                )}
              </div>
            ) : ready() ? (
              <Ready st={st()!} onAlias={poll} />
            ) : (
              <div class="flex flex-col gap-3">
                {languagePick()}
                <div class="flex flex-wrap items-center gap-2">
                  <Button variant="primary" isPending={sending()} onPress={() => void enable()}>
                    <Icon icon={chosen()?.download_bytes ? Download : Power} size={16} />
                    {st()!.error ? t("common.action.try_again") : t("voice.cmd.turn_on")}
                  </Button>
                  {st()!.enabled && (
                    <Button variant="ghost" isDisabled={sending()} onPress={() => void disable(false)}>
                      {t("voice.cmd.turn_off")}
                    </Button>
                  )}
                </div>
                <p class="text-xs text-muted">{downloadNote()}</p>
              </div>
            )}

            <p class="flex items-start gap-2 text-xs text-muted">
              <Icon icon={ShieldCheck} size={14} class="mt-0.5 shrink-0" />
              <span>{t("voice.cmd.privacy")}</span>
            </p>

            {ready() && !working() && (
              <div class="flex flex-col gap-3">
                <Separator class="mb-1" />
                {languagePick()}
                {language() !== st()!.language && (
                  <div class="flex flex-wrap items-center gap-3">
                    <Button variant="primary" isPending={sending()} onPress={() => void enable()}>
                      {t("voice.cmd.change_language")}
                    </Button>
                    <span class="text-xs text-muted">{downloadNote()}</span>
                  </div>
                )}
                <p class="text-xs text-muted">
                  {t("voice.cmd.knows", { n: st()!.sentences, count: count(st()!.sentences) })}
                  {st()!.memory_kb ? ` ${t("voice.cmd.memory", { size: bytes(st()!.memory_kb! * 1024) })}` : ""}
                </p>
                <div class="flex flex-wrap gap-2">
                  <Button variant="secondary" isDisabled={sending()} onPress={() => void disable(false)}>
                    <Icon icon={Power} size={16} />
                    {t("voice.cmd.turn_off")}
                  </Button>
                  <Button variant="ghost" isDisabled={sending()} onPress={() => void disable(true)}>
                    <Icon icon={Trash2} size={16} />
                    {t("voice.cmd.remove")}
                  </Button>
                </div>
              </div>
            )}
          </div>
        )
      }
    </Panel>
  );
}

/** Try a command, examples, and the names the engine cannot hear. */
function Ready(props: { st: SpeechEngine; onAlias: () => Promise<void> }) {
  const secure = signal(true);
  const why = signal("");
  const starting = signal(false);
  const recording = signal(false);
  const level = signal(0);
  const result = signal<VoiceRunResult | null>(null);
  const failed = signal("");
  let run: VoiceRun | null = null;
  let gone = false;
  clientEffect(() => {
    secure.set(window.isSecureContext);
    why.set(micSupport().reason ?? "");
    return () => {
      gone = true;
      run?.cancel();
      stopPlayback();
    };
  });

  const speak = async () => {
    if (recording()) return run?.stop();
    if (starting()) return;
    starting.set(true);
    result.set(null);
    failed.set("");
    try {
      run = await startVoiceRun({
        pipeline: props.st.pipeline,
        onLevel: (l) => level.set(l),
        onRecordingEnd: () => {
          recording.set(false);
          level.set(0);
        },
      });
      if (gone) return run.cancel();
      recording.set(true);
      const r = await run.done;
      if (r.error?.code === "cancelled") return;
      result.set(r);
      if (r.tts && !r.error) playTts(r.tts).catch(() => undefined); // the answer is on the screen as well
    } catch (err) {
      failed.set(errorMessage(err));
    } finally {
      run = null;
      recording.set(false);
      level.set(0);
      starting.set(false);
    }
  };

  const heard = computed(() => result()?.stt?.text.trim() ?? "");
  return (
    <div class="flex flex-col gap-4">
      {!secure() ? (
        <Alert status="warning">
          <Alert.Indicator />
          <Alert.Content>
            <Alert.Description>
              {t("voice.cmd.needs_https")}{" "}
              <a class="font-medium text-accent underline underline-offset-2" href="#/settings/system/https">
                {t("voice.cmd.https_link")}
              </a>
            </Alert.Description>
          </Alert.Content>
        </Alert>
      ) : why() ? (
        <p class="text-sm text-warning">{why()}</p>
      ) : (
        <div class="flex flex-wrap items-center gap-3">
          <Button variant={recording() ? "danger" : "primary"} isPending={starting() && !recording()} onPress={() => void speak()}>
            <Icon icon={recording() ? Square : Mic} size={16} />
            {recording() ? t("voice.test.stop") : t("voice.cmd.try")}
          </Button>
          {recording() && (
            <span role="status" class="flex items-center gap-2 text-xs text-danger">
              <span class="h-1.5 w-24 overflow-hidden rounded-full bg-danger/15">
                <span class="block h-full rounded-full bg-danger" style={{ width: `${Math.min(100, Math.round(level() * 800))}%` }} />
              </span>
              {t("voice.test.listening")}
            </span>
          )}
          {!recording() && <span class="text-xs text-muted">{t("voice.cmd.try_hint")}</span>}
        </div>
      )}

      <div role="status" class="flex flex-col gap-1 text-sm empty:hidden">
        {failed() && <p class="text-danger">{failed()}</p>}
        {result() && heard() && (
          <p>
            <span class="text-muted">{t("voice.test.heard")}</span> <span class="font-medium">{quoted(heard())}</span>
          </p>
        )}
        {result() && !heard() && <p>{t("voice.cmd.not_heard")}</p>}
        {result()?.reply && (
          <p>
            <span class="text-muted">{t("voice.test.answer")}</span> {result()!.reply}
          </p>
        )}
        {heard() && result()?.error && <p class="text-danger">{result()!.error!.message}</p>}
      </div>

      {props.st.examples.length > 0 && (
        <div>
          <p class="mb-1.5 text-sm font-medium">{t("voice.cmd.examples")}</p>
          <ul class="flex flex-wrap gap-1.5">
            <For each={props.st.examples} by={(e) => e}>
              {(e) => (
                <li>
                  <Chip size="lg">{quoted(e())}</Chip>
                </li>
              )}
            </For>
          </ul>
        </div>
      )}

      {props.st.unheard.length > 0 && (
        <div>
          <p class="text-sm font-medium">{t("voice.cmd.unheard", { n: props.st.unheard.length })}</p>
          <p class="mb-2 text-xs text-muted">{t("voice.cmd.unheard_hint", { language: localeInfo(props.st.language ?? "en").name })}</p>
          <div class="flex flex-col gap-2">
            <For each={props.st.unheard} by={(u) => `${u.kind}:${u.id}`}>
              {(u) => <UnheardRow item={u()} onSaved={props.onAlias} />}
            </For>
          </div>
        </div>
      )}
    </div>
  );
}

/** A device gets a second name here; a room has only one name, so it is renamed on its own page. */
function UnheardRow(props: { item: Unheard; onSaved: () => Promise<void> }) {
  const name = signal("");
  const busy = signal(false);
  const saved = signal("");
  const save = async () => {
    const alias = name().trim();
    if (!alias) return;
    const entry = registry().find((e) => e.entity_id === props.item.id);
    const r = await attempt(
      () => api.updateEntity(props.item.id, { aliases: [...(entry?.aliases ?? []), alias] }),
      t("voice.cmd.alias_failed"),
      undefined,
      busy,
    );
    if (!r) return;
    upsertRegistry(r);
    name.set("");
    saved.set(alias);
    void props.onSaved();
  };
  return (
    <div class="flex flex-wrap items-center gap-2 rounded-xl bg-surface-secondary px-3 py-2">
      <span class="min-w-32 flex-1 break-words text-sm">
        <bdi>{props.item.name}</bdi>
        {saved() && <span class="block text-xs text-muted">{t("voice.cmd.alias_saved", { name: saved() })}</span>}
      </span>
      {props.item.kind === "area" ? (
        <a class="text-sm font-medium text-accent underline underline-offset-2" href="#/settings/areas">
          {t("voice.cmd.rename_room")}
        </a>
      ) : (
        <form
          class="flex min-w-0 items-center gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <TextField variant={FIELD} aria-label={t("voice.cmd.alias_label", { name: props.item.name })} placeholder={t("voice.cmd.alias")} value={name} />
          <Button type="submit" size="sm" variant="secondary" isPending={busy()} isDisabled={!name().trim()}>
            {t("common.action.add")}
          </Button>
        </form>
      )}
    </div>
  );
}
