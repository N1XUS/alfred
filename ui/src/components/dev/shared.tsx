// i18n: strict
// Developer tools building blocks: the JSON / YAML data editor, a code result block and "Explain with Alfred".
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, type Signal } from "@rivetjs/reactivity";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Button } from "@rivetjs/ui/button";
import { CodeBlock } from "@rivetjs/ui/code-block";
import { Label } from "@rivetjs/ui/label";
import { Segment } from "@rivetjs/ui/segment";
import { TextArea } from "@rivetjs/ui/textarea";
import { Sparkles } from "lucide";
import { chatAllowed } from "../../api/store.ts";
import { ask, newChat } from "../../lib/chat.ts";
import { explainPrompt, type ExplainKind } from "../../lib/devExplain.ts";
import { detectFormat, formatData, parseData, type DataFormat } from "../../lib/devYaml.ts";
import { navigate } from "../../router.ts";
import { FIELD } from "../common.tsx";
import { t } from "../../lib/i18n.ts";

/** Format the data editors convert to when switched (kept while the app runs). */
export const dataFormat = signal<DataFormat>("yaml");

/** Parse error of a data text ("" when it parses or is empty). */
export function dataError(text: string): string {
  try {
    parseData(text);
    return "";
  } catch (err) {
    return (err as Error).message;
  }
}

/**
 * A text area for a mapping in YAML or JSON (auto-detected while typing). The YAML / JSON switch converts the text
 * when it parses. `class` sets the height; `labelHidden` keeps the label for screen readers only (a heading names it).
 */
export function DataEditor(props: { id: string; label: string; labelHidden?: boolean; text: Signal<string>; placeholder?: string; class?: string; hint?: Content }) {
  const error = computed(() => dataError(props.text()));
  const convert = (to: DataFormat) => {
    dataFormat.set(to);
    const src = props.text();
    if (!src.trim() || detectFormat(src) === to) return;
    try {
      props.text.set(formatData(parseData(src), to));
    } catch {
      /* keep the text: the error shows under it */
    }
  };
  return (
    <div class="flex flex-col gap-1.5">
      <div class={["flex items-center gap-2", props.labelHidden ? "justify-end" : "justify-between"]}>
        <Label for={props.id} class={props.labelHidden ? "sr-only" : "text-sm"}>
          {props.label}
        </Label>
        <Segment aria-label={t("developer.data.format_label", { label: props.label })} size="sm" selectedKey={dataFormat()} onSelectionChange={(k) => convert(k === "json" ? "json" : "yaml")}>
          <Segment.Item id="yaml">YAML</Segment.Item>
          <Segment.Item id="json">JSON</Segment.Item>
        </Segment>
      </div>
      <TextArea
        variant={FIELD}
        id={props.id}
        dir="ltr"
        class={`${props.class ?? "min-h-[8rem]"} w-full font-mono text-xs leading-relaxed`}
        spellCheck={false}
        placeholder={props.placeholder}
        aria-invalid={error() ? true : undefined}
        value={() => props.text()}
        onInput={(e) => props.text.set(e.currentTarget.value)}
      />
      {error() ? <p class="text-xs text-danger">{error()}</p> : props.hint ? <p class="text-xs text-muted">{props.hint}</p> : null}
    </div>
  );
}

/** Read-only code with a copy button (JSON by default). */
export function CodeResult(props: { code: string; language?: string; label: string; class?: string }) {
  return (
    // Code reads left to right in every language.
    <div dir="ltr" class="min-w-0">
      <CodeBlock class={props.class}>
        <CodeBlock.Header>
          <CodeBlock.Language language={props.language ?? "json"} />
          <CodeBlock.CopyButton code={() => props.code} aria-label={t("developer.data.copy", { label: props.label })} />
        </CodeBlock.Header>
        <CodeBlock.Code code={() => props.code} language={props.language ?? "json"} wrap aria-label={props.label} class="max-h-[28rem] overflow-auto" />
      </CodeBlock>
    </div>
  );
}

/** Send a developer-tools result into a new chat ("the AI-first bridge"); hidden when chat is not allowed. */
export function ExplainButton(props: { kind: ExplainKind; subject: () => string; payload: () => unknown; isDisabled?: boolean; prompt?: () => string }) {
  const explain = () => {
    // A tab with its own question (Template: Alfred-specific context) passes `prompt`.
    const q = props.prompt ? props.prompt() : explainPrompt(props.kind, props.subject(), props.payload());
    newChat();
    navigate("/");
    void ask(q);
  };
  return chatAllowed() ? (
    <Button size="sm" variant="ghost" isDisabled={props.isDisabled} onPress={explain}>
      <Icon icon={Sparkles} size={14} />
      {t("developer.explain.button")}
    </Button>
  ) : null;
}
