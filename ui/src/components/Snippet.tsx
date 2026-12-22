// i18n: strict
// A block of code, log or data on the kit CodeBlock: highlighted, scrollable (optionally capped), always left-to-right,
// with an optional header (a title and / or a translated copy button). Use it for every multi-line or copyable
// code-ish block (commands, YAML, JSON, logs, secrets); inline `<code>` in a sentence stays as is.
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { CodeBlock } from "@rivetjs/ui/code-block";
import { t } from "../lib/i18n.ts";

export function Snippet(props: {
  code: string | (() => string);
  /** Accessible name of the scroll region (the kit default is the English language name). */
  label: string;
  /** Highlighter language (`yaml`, `json`, `bash`, `log` …); default plain text. */
  language?: string;
  /** Header text; leave out for none (the language name is not translated, so it is not shown by default). */
  title?: Content;
  /** A copy button in the header. */
  copy?: boolean;
  /** Scroll after this height (CSS length), e.g. "16rem". */
  maxHeight?: string;
  /** Wrap long lines instead of scrolling sideways (tokens, hex dumps, crash notes). */
  wrap?: boolean;
  class?: string;
}) {
  const code = () => (typeof props.code === "function" ? props.code() : props.code);
  return (
    <CodeBlock dir="ltr" class={props.class} style={props.maxHeight ? { "--code-block-max-height": props.maxHeight } : undefined}>
      {props.copy || props.title ? (
        <CodeBlock.Header>
          <span class="min-w-0 truncate font-medium">{props.title}</span>
          {props.copy ? <CodeBlock.CopyButton code={code} aria-label={t("common.action.copy")} copiedLabel={t("common.action.copied")} /> : null}
        </CodeBlock.Header>
      ) : null}
      <CodeBlock.Code code={code} language={props.language ?? "plaintext"} wrap={props.wrap} aria-label={props.label} />
    </CodeBlock>
  );
}
