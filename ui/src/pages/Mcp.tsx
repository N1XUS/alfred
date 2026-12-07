// Settings → AI & MCP: endpoint URLs, "Connect Claude" snippets, MCP tokens (one create dialog) and the audit log.
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal, untrack } from "@rivetjs/reactivity";
import { clientEffect, For } from "@rivetjs/runtime/dom";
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
import { toast } from "@rivetjs/ui/toast";
import { Bot, Copy, Globe, House, KeyRound, Plus, RefreshCw, ShieldCheck, Sparkles, Trash2 } from "lucide";
import { errorMessage } from "../api/client.ts";
import { copyText, mcpApi, scopeLabel, type McpAuditRow, type McpAuditStatus, type McpInfo, type McpScope, type McpToken } from "../api/mcp.ts";
import { attempt, isAdmin } from "../api/store.ts";
import { confirm } from "../components/confirm.tsx";
import { FIELD, LoadError, Loading, PageHeader, Panel } from "../components/common.tsx";
import { dateTime, relativeTime, timeOnly } from "../lib/format.ts";
import { Tip } from "../components/Tip.tsx";

const TOKEN_PLACEHOLDER = "<TOKEN>";

/** Token created in this session (shown once; substituted into the snippets until the page is left). */
const freshToken = signal<string | null>(null);

async function copy(text: string, what = "Copied"): Promise<void> {
  if (await copyText(text)) toast.success(what);
  else toast.warning("Copy failed: select the text and copy it manually");
}

/** Standalone page (`#/ai-mcp`, linked from the sidebar's Advanced group). */
export function McpPage() {
  return (
    <div>
      <PageHeader title="AI & MCP" subtitle="Let Claude and other agents use your home." />
      <McpSection />
    </div>
  );
}

export function McpSection() {
  const info = signal<McpInfo | null>(null);
  const error = signal("");
  const load = async () => {
    error.set("");
    try {
      info.set(await mcpApi.info());
    } catch (err) {
      error.set(errorMessage(err));
    }
  };
  clientEffect(() => {
    void load();
  });

  return (
    <div class="flex flex-col gap-5">
      {() =>
        error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : !info() ? (
          <Loading />
        ) : (
          untrack(() => (
            <>
              <EndpointPanel info={info()!} />
              <ConnectPanel info={info()!} />
            </>
          ))
        )
      }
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
        {props.url ? <p class="truncate font-mono text-sm">{props.url}</p> : <p class="text-sm text-muted">{props.hint}</p>}
      </div>
      {props.url && (
        <Tip label="Copy URL">
          <Button isIconOnly size="sm" variant="ghost" aria-label={`Copy ${props.label} URL`} onPress={() => void copy(props.url ?? "", "URL copied")}>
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
      <div class="pointer-events-none absolute -right-20 -top-24 size-64 rounded-full bg-accent/15 blur-3xl" aria-hidden="true" />
      <div class="relative">
        <div class="mb-2 flex flex-wrap items-center gap-2">
          <Icon icon={Sparkles} size={18} class="text-accent" />
          <h2 class="font-semibold">MCP server</h2>
          <Chip size="sm" variant="soft" color="accent">
            {props.info.tool_count} tools
          </Chip>
          {props.info.protocol_versions[0] && (
            <Chip size="sm" variant="soft">
              MCP {props.info.protocol_versions[0]}
            </Chip>
          )}
        </div>
        <p class="mb-2 text-sm text-muted">Any MCP client (Claude, other agents) can see and control your home through this endpoint.</p>
        <div class="divide-y divide-separator">
          <UrlRow icon={House} label="Local network" url={props.info.endpoint_lan} hint="" />
          <UrlRow
            icon={Globe}
            label="Remote (relay)"
            url={props.info.endpoint_remote}
            hint="Remote access off. Turn it on under Remote access to reach Alfred from anywhere."
          />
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
          <h2 class="font-semibold">Connect Claude</h2>
        </div>
        <Segment aria-label="Client" size="sm" selectedKey={client}>
          <Segment.Item id="code">Claude Code</Segment.Item>
          <Segment.Item id="desktop">Claude Desktop</Segment.Item>
          <Segment.Item id="web">claude.ai</Segment.Item>
        </Segment>
      </div>
      {() => {
        const c = client();
        return untrack(() =>
          c === "web" ? (
            <div class="flex flex-col gap-3">
              <ol class="list-decimal space-y-1 pl-5 text-sm text-muted">
                <li>In claude.ai open Settings → Connectors → Add custom connector.</li>
                <li>Paste the remote endpoint URL below.</li>
                <li>Sign in to Alfred when asked and approve access. No token needed.</li>
              </ol>
              {props.info.endpoint_remote ? (
                <Snippet code={props.info.endpoint_remote} language="plaintext" />
              ) : (
                <Alert status="warning">
                  <Alert.Indicator />
                  <Alert.Content>
                    <Alert.Description>claude.ai needs remote access. Turn it on under Remote access first.</Alert.Description>
                  </Alert.Content>
                </Alert>
              )}
            </div>
          ) : (
            <div class="flex flex-col gap-3">
              <p class="text-sm text-muted">
                {c === "code" ? "Run in a terminal:" : "Add to claude_desktop_config.json (uses the alfred CLI as a local bridge):"}
              </p>
              <Snippet code={c === "code" ? codeSnippet() : desktopSnippet()} language={c === "code" ? "bash" : "json"} />
              <div class="flex flex-wrap items-center justify-between gap-3">
                <p class="text-xs text-muted">{freshToken() ? "Your new token is filled in." : `Replace ${TOKEN_PLACEHOLDER} with a token created below.`}</p>
                {hasRemote() && <Switch size="sm" isSelected={useRemote} label="Use remote URL" />}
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
    <CodeBlock>
      <CodeBlock.Header>
        <CodeBlock.Language language={props.language} />
        <CodeBlock.CopyButton code={props.code} />
      </CodeBlock.Header>
      <CodeBlock.Code code={props.code} language={props.language} />
    </CodeBlock>
  );
}

// ---------------- tokens ----------------

function TokensPanel() {
  const list = signal<McpToken[] | null>(null);
  const error = signal("");
  const open = signal(false);

  const load = async () => {
    error.set("");
    try {
      list.set(await mcpApi.tokens());
    } catch (err) {
      error.set(errorMessage(err));
      list.set([]);
    }
  };
  clientEffect(() => {
    void load();
  });

  const revoke = async (t: McpToken) => {
    const yes = await confirm({
      title: `Revoke “${t.name}”?`,
      body: t.kind === "oauth_access" ? `${t.client ?? "This app"} loses access to Alfred.` : "Anything using this token stops working.",
      confirmLabel: "Revoke",
      danger: true,
    });
    if (!yes) return;
    const ok = await attempt(() => mcpApi.deleteToken(t.id), "Could not revoke token", "Token revoked");
    if (ok) list.update((l) => (l ?? []).filter((x) => x.id !== t.id));
  };

  return (
    <Panel>
      <div class="mb-3 flex flex-wrap items-center justify-between gap-3">
        <div class="min-w-0">
          <h2 class="font-semibold">Agent access</h2>
          <p class="text-sm text-muted">Tokens and connected apps that can use the MCP server.</p>
        </div>
        <Button variant="primary" size="sm" onPress={() => open.set(true)}>
          <Icon icon={Plus} size={16} />
          New token
        </Button>
      </div>
      {() =>
        list() === null ? (
          <Loading />
        ) : error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : !list()!.length ? (
          <p class="py-2 text-sm text-muted">No agents connected yet.</p>
        ) : (
          <ul class="-mx-1 divide-y divide-separator">
            <For each={list()!} by={(t) => t.id}>
              {(t) => (
                <li class="flex items-center gap-3 px-1 py-2.5">
                  <Icon icon={t().kind === "oauth_access" ? ShieldCheck : KeyRound} size={18} class="shrink-0 text-muted" />
                  <div class="min-w-0 flex-1">
                    <p class="truncate text-sm font-medium">{t().kind === "oauth_access" && t().client ? t().client : t().name}</p>
                    <p class="truncate text-xs text-muted">
                      {t().last_used_at ? `Used ${relativeTime(t().last_used_at)}` : "Never used"}
                      {t().expires_at ? ` · expires ${dateTime(t().expires_at)}` : ""}
                      {t().allow_sensitive ? " · no confirmation for sensitive actions" : ""}
                    </p>
                  </div>
                  <Chip size="sm" variant="soft" color={t().scope === "admin" ? "danger" : t().scope === "control" ? "accent" : "default"}>
                    {scopeLabel(t().scope)}
                  </Chip>
                  <Tip label="Revoke token">
                    <Button isIconOnly size="sm" variant="ghost" aria-label={`Revoke ${t().name}`} onPress={() => revoke(t())}>
                      <Icon icon={Trash2} size={14} />
                    </Button>
                  </Tip>
                </li>
              )}
            </For>
          </ul>
        )
      }
      <CreateTokenModal open={open} onCreated={() => void load()} />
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
    const t = await attempt(
      () =>
        mcpApi.createToken({
          name: n,
          scope: scope() as McpScope,
          allow_sensitive: allowSensitive(),
          ...(days ? { expires_days: Number(days) } : {}),
        }),
      "Could not create token",
    );
    busy.set(false);
    if (!t) return;
    created.set({ name: t.name, token: t.token });
    freshToken.set(t.token);
    props.onCreated();
  };

  const close = () => {
    props.open.set(false);
    reset();
  };

  return (
    <Modal.Content isOpen={props.open} size="md" isDismissable={!created()} onOpenChange={(o: boolean) => !o && reset()}>
      <Modal.Header>
        <Modal.Heading>{created() ? `Token “${created()!.name}” created` : "New MCP token"}</Modal.Heading>
      </Modal.Header>
      {() =>
        created() ? (
          <>
            <Modal.Body>
              <Alert status="warning" class="mb-3">
                <Alert.Indicator />
                <Alert.Content>
                  <Alert.Description>Copy it now. It is shown only once. The Connect Claude snippets above now include it.</Alert.Description>
                </Alert.Content>
              </Alert>
              <code class="block select-all break-all rounded-xl bg-surface-secondary p-3 font-mono text-xs">{created()?.token ?? ""}</code>
            </Modal.Body>
            <Modal.Footer>
              <Button variant="secondary" onPress={() => void copy(created()?.token ?? "", "Token copied")}>
                <Icon icon={Copy} size={16} />
                Copy
              </Button>
              <Button variant="primary" onPress={close}>
                Done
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
              <TextField variant={FIELD} label="Name" value={name} placeholder="e.g. Claude Code on laptop" autoComplete="off" autoFocus isRequired />
              <Pick
                variant={FIELD}
                label="Access"
                items={[
                  { value: "read", label: "Read only: see states and history" },
                  { value: "control", label: "Control: also operate devices" },
                  { value: "admin", label: "Admin: also change configuration", isDisabled: !isAdmin() },
                ]}
                value={scope}
              />
              <div>
                <Switch isSelected={allowSensitive} label="Allow sensitive actions without confirmation" />
                <p class="mt-1 text-xs text-muted">Off: unlocking doors, disarming alarms and similar wait for your approval here.</p>
              </div>
              <TextField
                variant={FIELD}
                label="Expires after (days)"
                value={expires}
                placeholder="Never"
                inputMode="numeric"
                autoComplete="off"
                isInvalid={expiresInvalid()}
                errorMessage="Whole number of days"
              />
            </Modal.Body>
            <Modal.Footer>
              <Button variant="tertiary" onPress={close}>
                Cancel
              </Button>
              <Button type="submit" variant="primary" isPending={busy()} isDisabled={!name().trim() || expiresInvalid()}>
                <Icon icon={KeyRound} size={16} />
                Create
              </Button>
            </Modal.Footer>
          </form>
        )
      }
    </Modal.Content>
  );
}

// ---------------- audit ----------------

const STATUS_COLOR: Record<McpAuditStatus, "success" | "danger" | "warning" | "accent" | "default"> = {
  ok: "success",
  error: "danger",
  denied: "danger",
  confirmation_required: "warning",
  rate_limited: "warning",
};
const STATUS_LABEL: Record<McpAuditStatus, string> = {
  ok: "OK",
  error: "Error",
  denied: "Denied",
  confirmation_required: "Needs approval",
  rate_limited: "Rate limited",
};

function who(r: McpAuditRow): string {
  return [r.client ?? r.token_name ?? (r.source === "ui" ? "UI" : r.source === "assistant" ? "Assistant" : null), r.user].filter(Boolean).join(" · ") || "—";
}

function AuditPanel() {
  const rows = signal<McpAuditRow[] | null>(null);
  const error = signal("");
  const busy = signal(false);
  const load = async () => {
    error.set("");
    busy.set(true);
    try {
      rows.set(await mcpApi.audit(100));
    } catch (err) {
      error.set(errorMessage(err));
    } finally {
      busy.set(false);
    }
  };
  clientEffect(() => {
    void load();
  });
  const items = computed(() => rows() ?? []);

  return (
    <Panel>
      <div class="mb-3 flex items-center justify-between gap-3">
        <div>
          <h2 class="font-semibold">Activity</h2>
          <p class="text-sm text-muted">Recent tool calls by agents.</p>
        </div>
        <Tip label="Refresh activity">
          <Button isIconOnly size="sm" variant="ghost" aria-label="Refresh activity" isPending={busy()} onPress={load}>
            <Icon icon={RefreshCw} size={14} />
          </Button>
        </Tip>
      </div>
      {() =>
        error() ? (
          <LoadError message={error()} onRetry={load} />
        ) : rows() === null ? (
          <Loading />
        ) : !rows()!.length ? (
          <p class="py-2 text-sm text-muted">No tool calls yet.</p>
        ) : (
          untrack(() => (
            <Table>
              <Table.ScrollContainer>
                <Table.Content aria-label="MCP activity" class="min-w-[640px]">
                  <Table.Header>
                    <Table.Column id="at">Time</Table.Column>
                    <Table.Column id="who">Who</Table.Column>
                    <Table.Column isRowHeader id="tool">
                      Tool
                    </Table.Column>
                    <Table.Column id="status">Status</Table.Column>
                    <Table.Column id="ms">Duration</Table.Column>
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
                          <span class="font-mono text-xs" title={r.error ?? JSON.stringify(r.args)}>
                            {r.tool}
                          </span>
                        </Table.Cell>
                        <Table.Cell>
                          <Chip size="sm" variant="soft" color={STATUS_COLOR[r.status] ?? "default"}>
                            {STATUS_LABEL[r.status] ?? r.status}
                          </Chip>
                        </Table.Cell>
                        <Table.Cell>
                          <span class="tabular-nums text-muted">{r.duration_ms} ms</span>
                        </Table.Cell>
                      </Table.Row>
                    )}
                  </Table.Body>
                </Table.Content>
              </Table.ScrollContainer>
            </Table>
          ))
        )
      }
    </Panel>
  );
}
