// i18n: strict
// Settings → AI & MCP: endpoint URLs, "Connect Claude" snippets, MCP tokens (one create dialog) and the audit log.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { For } from "@rivetjs/runtime/dom";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Chip } from "@rivetjs/ui/chip";
import { CodeBlock } from "@rivetjs/ui/code-block";
import { Modal } from "@rivetjs/ui/modal";
import { Pick } from "../components/Pick.tsx";
import { Segment } from "@rivetjs/ui/segment";
import { Switch } from "@rivetjs/ui/switch";
import { Table } from "@rivetjs/ui/table";
import { TextField } from "@rivetjs/ui/textfield";
import { Bot, Copy, Globe, House, KeyRound, Plus, RefreshCw, ShieldCheck, Sparkles, Trash2 } from "lucide";
import { mcpApi, type McpAuditRow, type McpAuditStatus, type McpInfo, type McpScope, type McpToken } from "../api/mcp.ts";
import { attempt, isAdmin } from "../api/store.ts";
import { confirm } from "../components/confirm.tsx";
import { FIELD, PageHeader, Panel, Loaded, useLoad, SecretReveal, StatusChip, type Tone } from "../components/common.tsx";
import { dateTime, relativeTime, timeOnly } from "../lib/format.ts";
import { t } from "../lib/i18n.ts";
import { Tip } from "../components/Tip.tsx";
import { copy } from "../lib/clipboard.ts";

const TOKEN_PLACEHOLDER = "<TOKEN>";

/** Token created in this session (shown once; substituted into the snippets until the page is left). */
const freshToken = signal<string | null>(null);

/** Short label of a token's access level. */
function scopeName(s: McpScope): string {
  return s === "read" ? t("admin.mcp.scope.read") : s === "control" ? t("admin.mcp.scope.control") : t("admin.mcp.scope.admin");
}

/** Standalone page (`#/ai-mcp`, linked from the sidebar's Advanced group). */
export function McpPage() {
  return (
    <div>
      <PageHeader title={t("admin.mcp.page_title")} subtitle={t("admin.mcp.page_subtitle")} />
      <McpSection />
    </div>
  );
}

function McpSection() {
  const info = useLoad(() => mcpApi.info());

  return (
    <div class="flex flex-col gap-5">
      <Loaded of={info}>
        {(i) => (
          <>
            <EndpointPanel info={i()} />
            <ConnectPanel info={i()} />
          </>
        )}
      </Loaded>
      <TokensPanel />
      {isAdmin() && <AuditPanel />}
    </div>
  );
}

// ---------------- endpoints ----------------

function UrlRow(props: { icon: typeof House; label: string; url: string | null; hint: string }) {
  return (
    <div class="flex items-center gap-3 py-2">
      <span class="grid size-9 shrink-0 place-items-center rounded-xl bg-surface-secondary text-muted">
        <Icon icon={props.icon} size={16} />
      </span>
      <div class="min-w-0 flex-1">
        <p class="text-xs font-medium text-muted">{props.label}</p>
        {props.url ? (
          <p class="truncate font-mono text-sm" dir="ltr">
            {props.url}
          </p>
        ) : (
          <p class="text-sm text-muted">{props.hint}</p>
        )}
      </div>
      {props.url && (
        <Tip label={t("admin.mcp.copy_url")}>
          <Button
            isIconOnly
            size="sm"
            variant="ghost"
            aria-label={t("admin.mcp.copy_url_named", { name: props.label })}
            onPress={() => void copy(props.url ?? "", t("admin.mcp.url_copied"))}
          >
            <Icon icon={Copy} size={14} />
          </Button>
        </Tip>
      )}
    </div>
  );
}

function EndpointPanel(props: { info: McpInfo }) {
  return (
    <section class="relative overflow-hidden rounded-2xl border border-separator bg-surface p-4 shadow-xs sm:p-5">
      <div class="pointer-events-none absolute -end-20 -top-24 size-64 rounded-full bg-accent/15 blur-3xl" aria-hidden="true" />
      <div class="relative">
        <div class="mb-2 flex flex-wrap items-center gap-2">
          <Icon icon={Sparkles} size={18} class="text-accent" />
          <h2 class="font-semibold">{t("admin.mcp.server_title")}</h2>
          <Chip size="sm" variant="soft" color="accent">
            {t("admin.mcp.tool_count", { n: props.info.tool_count })}
          </Chip>
          {props.info.protocol_versions[0] && (
            <Chip size="sm" variant="soft">
              {/* i18n-ignore: protocol name + version */}
              MCP {props.info.protocol_versions[0]}
            </Chip>
          )}
        </div>
        <p class="mb-2 text-sm text-muted">{t("admin.mcp.server_intro")}</p>
        <div class="divide-y divide-separator">
          <UrlRow icon={House} label={t("admin.mcp.endpoint_lan")} url={props.info.endpoint_lan} hint="" />
          <UrlRow icon={Globe} label={t("admin.mcp.endpoint_remote")} url={props.info.endpoint_remote} hint={t("admin.mcp.remote_off")} />
        </div>
      </div>
    </section>
  );
}

// ---------------- connect Claude ----------------

function ConnectPanel(props: { info: McpInfo }) {
  const client = signal<string | number | null>("code");
  const useRemote = signal(false);
  const hasRemote = computed(() => !!props.info.endpoint_remote);
  const endpoint = computed(() => (useRemote() && props.info.endpoint_remote ? props.info.endpoint_remote : props.info.endpoint_lan));
  const baseUrl = computed(() => (useRemote() && props.info.base_url_remote ? props.info.base_url_remote : props.info.base_url_lan));
  const tok = computed(() => freshToken() ?? TOKEN_PLACEHOLDER);

  const codeSnippet = computed(() => `claude mcp add --transport http alfred ${endpoint()} --header "Authorization: Bearer ${tok()}"`);
  const desktopSnippet = computed(() =>
    JSON.stringify({ mcpServers: { alfred: { command: "alfred", args: ["mcp", "--url", baseUrl(), "--token", tok()] } } }, null, 2),
  );

  return (
    <Panel>
      <div class="mb-3 flex flex-wrap items-center justify-between gap-3">
        <div class="flex items-center gap-2">
          <Icon icon={Bot} size={18} class="text-muted" />
          <h2 class="font-semibold">{t("admin.mcp.connect_title")}</h2>
        </div>
        <Segment aria-label={t("admin.mcp.client")} size="sm" selectedKey={client}>
          {/* i18n-ignore: product names */}
          <Segment.Item id="code">Claude Code</Segment.Item>
          {/* i18n-ignore */}
          <Segment.Item id="desktop">Claude Desktop</Segment.Item>
          {/* i18n-ignore */}
          <Segment.Item id="web">claude.ai</Segment.Item>
        </Segment>
      </div>
      {() => {
        const c = client();
        return untrack(() =>
          c === "web" ? (
            <div class="flex flex-col gap-3">
              <ol class="list-decimal space-y-1 ps-5 text-sm text-muted">
                <li>{t("admin.mcp.web.step_1")}</li>
                <li>{t("admin.mcp.web.step_2")}</li>
                <li>{t("admin.mcp.web.step_3")}</li>
              </ol>
              {props.info.endpoint_remote ? (
                <Snippet code={props.info.endpoint_remote} language="plaintext" />
              ) : (
                <Alert status="warning">
                  <Alert.Indicator />
                  <Alert.Content>
                    <Alert.Description>{t("admin.mcp.web.needs_remote")}</Alert.Description>
                  </Alert.Content>
                </Alert>
              )}
            </div>
          ) : (
            <div class="flex flex-col gap-3">
              <p class="text-sm text-muted">{c === "code" ? t("admin.mcp.code_hint") : t("admin.mcp.desktop_hint")}</p>
              <Snippet code={c === "code" ? codeSnippet() : desktopSnippet()} language={c === "code" ? "bash" : "json"} />
              <div class="flex flex-wrap items-center justify-between gap-3">
                <p class="text-xs text-muted">{freshToken() ? t("admin.mcp.token_filled") : t("admin.mcp.token_replace", { placeholder: TOKEN_PLACEHOLDER })}</p>
                {hasRemote() && <Switch size="sm" isSelected={useRemote} label={t("admin.mcp.use_remote")} />}
              </div>
            </div>
          ),
        );
      }}
    </Panel>
  );
}

function Snippet(props: { code: string; language: string }) {
  return (
    <div dir="ltr">
      <CodeBlock>
        <CodeBlock.Header>
          <CodeBlock.Language language={props.language} />
          <CodeBlock.CopyButton code={props.code} />
        </CodeBlock.Header>
        <CodeBlock.Code code={props.code} language={props.language} />
      </CodeBlock>
    </div>
  );
}

// ---------------- tokens ----------------

function TokensPanel() {
  const loader = useLoad(() => mcpApi.tokens());
  const list = loader.data;
  const open = signal(false);

  const revoke = async (tk: McpToken) => {
    const yes = await confirm({
      title: t("admin.mcp.revoke_q", { name: tk.name }),
      body:
        tk.kind === "oauth_access"
          ? tk.client
            ? t("admin.mcp.revoke_app_body", { client: tk.client })
            : t("admin.mcp.revoke_app_body_unknown")
          : t("admin.mcp.revoke_token_body"),
      confirmLabel: t("admin.mcp.revoke"),
    });
    if (!yes) return;
    const ok = await attempt(() => mcpApi.deleteToken(tk.id), t("admin.mcp.revoke_failed"), t("admin.mcp.revoked"));
    if (ok) list.update((l) => (l ?? []).filter((x) => x.id !== tk.id));
  };

  /** "Used 3 days ago · expires … · no confirmation for sensitive actions". */
  const details = (tk: McpToken) =>
    [
      tk.last_used_at ? t("admin.mcp.token.used", { when: relativeTime(tk.last_used_at) }) : t("admin.mcp.token.never_used"),
      tk.expires_at ? t("admin.mcp.token.expires", { when: dateTime(tk.expires_at) }) : "",
      tk.allow_sensitive ? t("admin.mcp.token.no_confirmation") : "",
    ]
      .filter(Boolean)
      .join(" · ");

  return (
    <Panel>
      <div class="mb-3 flex flex-wrap items-center justify-between gap-3">
        <div class="min-w-0">
          <h2 class="font-semibold">{t("admin.mcp.tokens_title")}</h2>
          <p class="text-sm text-muted">{t("admin.mcp.tokens_intro")}</p>
        </div>
        <Button variant="primary" size="sm" onPress={() => open.set(true)}>
          <Icon icon={Plus} size={16} />
          {t("admin.mcp.new_token")}
        </Button>
      </div>
      <Loaded of={loader} empty={() => <p class="py-2 text-sm text-muted">{t("admin.mcp.tokens_empty")}</p>}>
        {(tokens) => (
          <ul class="-mx-1 divide-y divide-separator">
            <For each={tokens()} by={(tk) => tk.id}>
              {(tk) => (
                <li class="flex items-center gap-3 px-1 py-2.5">
                  <Icon icon={tk().kind === "oauth_access" ? ShieldCheck : KeyRound} size={18} class="shrink-0 text-muted" />
                  <div class="min-w-0 flex-1">
                    <p class="truncate text-sm font-medium">{tk().kind === "oauth_access" && tk().client ? tk().client : tk().name}</p>
                    <p class="truncate text-xs text-muted">{details(tk())}</p>
                  </div>
                  <Chip size="sm" variant="soft" color={tk().scope === "admin" ? "danger" : tk().scope === "control" ? "accent" : "default"}>
                    {scopeName(tk().scope)}
                  </Chip>
                  <Tip label={t("admin.mcp.revoke_token")}>
                    <Button isIconOnly size="sm" variant="ghost" aria-label={t("admin.mcp.revoke_named", { name: tk().name })} onPress={() => revoke(tk())}>
                      <Icon icon={Trash2} size={14} />
                    </Button>
                  </Tip>
                </li>
              )}
            </For>
          </ul>
        )}
      </Loaded>
      <CreateTokenModal open={open} onCreated={() => void loader.reload()} />
    </Panel>
  );
}

function CreateTokenModal(props: { open: ReturnType<typeof signal<boolean>>; onCreated: () => void }) {
  const name = signal("");
  const scope = signal<string>("control");
  const allowSensitive = signal(false);
  const expires = signal("");
  const busy = signal(false);
  const created = signal<{ name: string; token: string } | null>(null);
  const expiresInvalid = computed(() => {
    const v = expires().trim();
    return v !== "" && !(/^\d+$/.test(v) && Number(v) > 0);
  });

  const reset = () => {
    name.set("");
    scope.set("control");
    allowSensitive.set(false);
    expires.set("");
    created.set(null);
  };

  const create = async () => {
    const n = name().trim();
    if (!n || expiresInvalid() || busy()) return;
    busy.set(true);
    const days = expires().trim();
    const tk = await attempt(
      () =>
        mcpApi.createToken({
          name: n,
          scope: scope() as McpScope,
          allow_sensitive: allowSensitive(),
          ...(days ? { expires_days: Number(days) } : {}),
        }),
      t("admin.mcp.create_failed"),
    );
    busy.set(false);
    if (!tk) return;
    created.set({ name: tk.name, token: tk.token });
    freshToken.set(tk.token);
    props.onCreated();
  };

  const close = () => {
    props.open.set(false);
    reset();
  };

  return (
    <Modal.Content isOpen={props.open} size="md" isDismissable={!created()} onOpenChange={(o: boolean) => !o && reset()}>
      <Modal.Header>
        <Modal.Heading>{created() ? t("admin.mcp.created_title", { name: created()!.name }) : t("admin.mcp.new_title")}</Modal.Heading>
      </Modal.Header>
      {() =>
        created() ? (
          <>
            <Modal.Body>
              <SecretReveal value={created()?.token ?? ""} note={t("admin.mcp.created_note")} />
            </Modal.Body>
            <Modal.Footer>
              <Button variant="secondary" onPress={() => void copy(created()?.token ?? "", t("admin.mcp.token_copied"))}>
                <Icon icon={Copy} size={16} />
                {t("common.action.copy")}
              </Button>
              <Button variant="primary" onPress={close}>
                {t("common.action.done")}
              </Button>
            </Modal.Footer>
          </>
        ) : (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void create();
            }}
          >
            <Modal.Body class="flex flex-col gap-4">
              <TextField
                variant={FIELD}
                label={t("admin.mcp.form.name")}
                value={name}
                placeholder={t("admin.mcp.form.name_placeholder")}
                autoComplete="off"
                autoFocus
                isRequired
              />
              <Pick
                variant={FIELD}
                label={t("admin.mcp.form.access")}
                items={[
                  { value: "read", label: t("admin.mcp.form.access_read") },
                  { value: "control", label: t("admin.mcp.form.access_control") },
                  { value: "admin", label: t("admin.mcp.form.access_admin"), isDisabled: !isAdmin() },
                ]}
                value={scope}
              />
              <div>
                <Switch isSelected={allowSensitive} label={t("admin.mcp.form.allow_sensitive")} />
                <p class="mt-1 text-xs text-muted">{t("admin.mcp.form.allow_sensitive_hint")}</p>
              </div>
              <TextField
                variant={FIELD}
                label={t("admin.mcp.form.expires")}
                value={expires}
                placeholder={t("admin.mcp.form.expires_never")}
                inputMode="numeric"
                autoComplete="off"
                isInvalid={expiresInvalid()}
                errorMessage={t("admin.mcp.form.expires_invalid")}
              />
            </Modal.Body>
            <Modal.Footer>
              <Button variant="tertiary" onPress={close}>
                {t("common.action.cancel")}
              </Button>
              <Button type="submit" variant="primary" isPending={busy()} isDisabled={!name().trim() || expiresInvalid()}>
                <Icon icon={KeyRound} size={16} />
                {t("admin.mcp.form.create")}
              </Button>
            </Modal.Footer>
          </form>
        )
      }
    </Modal.Content>
  );
}

// ---------------- audit ----------------

/** Status chip per audit outcome: label getters so the text follows the active language. */
const AUDIT_STATUS: Record<McpAuditStatus, { readonly label: string; tone: Tone }> = {
  ok: {
    get label() {
      return t("admin.mcp.audit.status.ok");
    },
    tone: "success",
  },
  error: {
    get label() {
      return t("admin.mcp.audit.status.error");
    },
    tone: "danger",
  },
  denied: {
    get label() {
      return t("admin.mcp.audit.status.denied");
    },
    tone: "danger",
  },
  confirmation_required: {
    get label() {
      return t("admin.mcp.audit.status.confirmation_required");
    },
    tone: "warning",
  },
  rate_limited: {
    get label() {
      return t("admin.mcp.audit.status.rate_limited");
    },
    tone: "warning",
  },
};

function who(r: McpAuditRow): string {
  const source = r.source === "ui" ? t("admin.mcp.audit.source_ui") : r.source === "assistant" ? t("admin.mcp.audit.source_assistant") : null;
  return [r.client ?? r.token_name ?? source, r.user].filter(Boolean).join(" · ") || "—";
}

function AuditPanel() {
  const busy = signal(false);
  const loader = useLoad(async () => {
    busy.set(true);
    try {
      return await mcpApi.audit(100);
    } finally {
      busy.set(false);
    }
  });
  const { data: rows, reload: load } = loader;
  const items = computed(() => rows() ?? []);

  return (
    <Panel>
      <div class="mb-3 flex items-center justify-between gap-3">
        <div>
          <h2 class="font-semibold">{t("admin.mcp.audit.title")}</h2>
          <p class="text-sm text-muted">{t("admin.mcp.audit.intro")}</p>
        </div>
        <Tip label={t("admin.mcp.audit.refresh")}>
          <Button isIconOnly size="sm" variant="ghost" aria-label={t("admin.mcp.audit.refresh")} isPending={busy()} onPress={load}>
            <Icon icon={RefreshCw} size={14} />
          </Button>
        </Tip>
      </div>
      <Loaded of={loader} empty={() => <p class="py-2 text-sm text-muted">{t("admin.mcp.audit.empty")}</p>}>
        {() => (
          <Table>
            <Table.ScrollContainer>
              <Table.Content aria-label={t("admin.mcp.audit.table")} class="min-w-[640px]">
                <Table.Header>
                  <Table.Column id="at">{t("admin.mcp.audit.col.time")}</Table.Column>
                  <Table.Column id="who">{t("admin.mcp.audit.col.who")}</Table.Column>
                  <Table.Column isRowHeader id="tool">
                    {t("admin.mcp.audit.col.tool")}
                  </Table.Column>
                  <Table.Column id="status">{t("admin.mcp.audit.col.status")}</Table.Column>
                  <Table.Column id="ms">{t("admin.mcp.audit.col.duration")}</Table.Column>
                </Table.Header>
                <Table.Body items={items}>
                  {(r: McpAuditRow) => (
                    <Table.Row id={r.id}>
                      <Table.Cell>
                        <span class="tabular-nums text-muted" title={dateTime(r.at)}>
                          {timeOnly(r.at)}
                        </span>
                      </Table.Cell>
                      <Table.Cell>
                        <span class="truncate">{who(r)}</span>
                      </Table.Cell>
                      <Table.Cell>
                        <span class="font-mono text-xs" dir="ltr" title={r.error ?? JSON.stringify(r.args)}>
                          {r.tool}
                        </span>
                      </Table.Cell>
                      <Table.Cell>
                        <StatusChip map={AUDIT_STATUS} value={r.status} />
                      </Table.Cell>
                      <Table.Cell>
                        <span class="tabular-nums text-muted">{t("admin.mcp.audit.ms", { n: r.duration_ms })}</span>
                      </Table.Cell>
                    </Table.Row>
                  )}
                </Table.Body>
              </Table.Content>
            </Table.ScrollContainer>
          </Table>
        )}
      </Loaded>
    </Panel>
  );
}
