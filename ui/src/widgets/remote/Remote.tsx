// remote.buttons: a button grid of learned IR commands (attribute `commands`), `remote.send_command` on press,
// plus a "learn new" flow (`remote.learn_command`) and removal (`remote.delete_command`).
// Remotes with `layout: "tv"` (webostv / samsungtv) get a TV remote instead: D-pad, OK, back / home / menu,
// volume and channel rockers, number pad and colour keys (generic names the TV integrations map to their keys).
import { SuggestInput } from "../../components/SuggestInput.tsx";
import { Icon } from "@rivetjs/kit/icon";
import { computed, signal } from "@rivetjs/reactivity";
import { For, Show } from "@rivetjs/runtime/dom";
import { Button } from "@rivetjs/ui/button";
import { Modal } from "@rivetjs/ui/modal";
import { Pick } from "../../components/Pick.tsx";
import { Spinner } from "@rivetjs/ui/spinner";
import { TextField } from "@rivetjs/ui/textfield";
import { Input } from "@rivetjs/ui/input";
import { Label } from "@rivetjs/ui/label";
import { toast } from "@rivetjs/ui/toast";
import {
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  CircleDot,
  FastForward,
  Hash,
  House,
  Info,
  Menu,
  Minus,
  Pause,
  Play,
  Plus,
  Power,
  Radio,
  Rewind,
  Square,
  Trash2,
  Tv,
  Undo2,
  Volume1,
  Volume2,
  VolumeX,
  WandSparkles,
  Wind,
  Snowflake,
  SlidersHorizontal,
  Dot,
  Flame,
  X,
} from "lucide";
import { api, errorMessage } from "../../api/client.ts";
import { applyStates } from "../../api/ws.ts";
import { isUnavailable, prettify } from "../../api/store.ts";
import { entity } from "../../api/ws.ts";
import type { IconData } from "../../lib/icons.ts";
import { remoteCommands } from "../caps.ts";
import { WidgetFrame, WidgetHeader } from "../parts.tsx";
import type { WidgetProps } from "../types.ts";
import { FIELD } from "../../components/common.tsx";
import { Tip } from "../../components/Tip.tsx";

const CMD_ICONS: [RegExp, IconData][] = [
  [/temp(erature)?_?(up|\+)/, Plus],
  [/temp(erature)?_?(down|-)/, Minus],
  [/ch(annel)?_?(up|\+)/, ChevronUp],
  [/ch(annel)?_?(down|-)/, ChevronDown],
  [/^(power|on_off|power_toggle|toggle)$/, Power],
  [/^power_?on$|^on$/, Power],
  [/^power_?off$|^off$/, Power],
  [/vol(ume)?_?(up|\+)/, Volume2],
  [/vol(ume)?_?(down|-)/, Volume1],
  [/mute/, VolumeX],
  [/^(up|nav_up|dpad_up)$/, ChevronUp],
  [/^(down|nav_down|dpad_down)$/, ChevronDown],
  [/^(left|nav_left|dpad_left)$/, ChevronLeft],
  [/^(right|nav_right|dpad_right)$/, ChevronRight],
  [/^(ok|enter|select|center)$/, CircleDot],
  [/menu/, Menu],
  [/home/, House],
  [/back|return/, Undo2],
  [/^play$/, Play],
  [/pause/, Pause],
  [/stop/, Square],
  [/rewind|rew/, Rewind],
  [/forward|ffwd/, FastForward],
  [/info/, Info],
  [/input|source|hdmi/, Tv],
  [/^\d$/, Hash],
  [/fan|swing/, Wind],
  [/mode/, SlidersHorizontal],
  [/cool/, Snowflake],
  [/heat/, Flame],
  [/radio|tuner/, Radio],
];

export function commandIcon(cmd: string): IconData | undefined {
  const c = cmd.toLowerCase();
  return CMD_ICONS.find(([re]) => re.test(c))?.[1];
}

async function remoteCall(service: string, data: Record<string, unknown>): Promise<boolean> {
  try {
    const res = await api.callService("remote", service, data);
    applyStates(res?.changed_states ?? []);
    return true;
  } catch (err) {
    toast.danger(`remote.${service} failed`, {
      description: errorMessage(err),
      timeout: 8000,
    });
    return false;
  }
}

const isTvLayout = (st: { attributes: Record<string, unknown> } | undefined) => st?.attributes.layout === "tv";

/** TV remote (`layout: "tv"`): sends generic command names via `remote.send_command`. */
export function TvRemote(props: { entityId: string; compact?: boolean }) {
  const st = entity(props.entityId);
  const numbers = signal(false);
  const flash = signal("");
  const dis = () => isUnavailable(st());
  const on = () => st()?.state === "on";
  const send = async (command: string) => {
    flash.set(command);
    await remoteCall("send_command", { entity_id: props.entityId, command });
    setTimeout(() => flash() === command && flash.set(""), 200);
  };
  const key = (command: string, label: string, icon: IconData, extra = "") => (
    <Tip label={label}>
      <Button
        isIconOnly
        size={props.compact ? "sm" : "md"}
        variant={flash() === command ? "primary" : "secondary"}
        class={extra}
        aria-label={label}
        isDisabled={dis() || !on()}
        onPress={() => void send(command)}
      >
        <Icon icon={icon} size={props.compact ? 16 : 18} />
      </Button>
    </Tip>
  );
  const COLORS: [string, string][] = [
    ["red", "bg-red-500"],
    ["green", "bg-green-500"],
    ["yellow", "bg-yellow-400"],
    ["blue", "bg-blue-500"],
  ];
  return (
    <div class="flex flex-col items-center gap-3" role="group" aria-label="TV remote">
      <div class="flex w-full items-center justify-between">
        <Tip label={on() ? "Turn off" : "Turn on"}>
          <Button
            isIconOnly
            size="sm"
            variant={on() ? "danger-soft" : "secondary"}
            aria-label={on() ? "Turn off" : "Turn on"}
            isDisabled={dis()}
            onPress={() => void remoteCall(on() ? "turn_off" : "turn_on", { entity_id: props.entityId })}
          >
            <Icon icon={Power} size={16} />
          </Button>
        </Tip>
        <div class="flex gap-1">
          {key("info", "Info", Info)}
          {key("menu", "Menu", Menu)}
          <Tip label="Number pad">
            <Button
              size="sm"
              variant={numbers() ? "primary" : "ghost"}
              aria-pressed={numbers() ? "true" : "false"}
              aria-label="Number pad"
              isDisabled={dis() || !on()}
              onPress={() => numbers.update((v) => !v)}
            >
              <Icon icon={Hash} size={16} />
            </Button>
          </Tip>
        </div>
      </div>
      <div class="grid grid-cols-3 gap-1.5">
        <span />
        {key("up", "Up", ChevronUp)}
        <span />
        {key("left", "Left", ChevronLeft)}
        {key("ok", "OK", CircleDot, "rounded-full")}
        {key("right", "Right", ChevronRight)}
        {key("back", "Back", Undo2)}
        {key("down", "Down", ChevronDown)}
        {key("home", "Home", House)}
      </div>
      <div class="flex w-full items-stretch justify-between gap-3">
        <div class="flex flex-col items-center gap-1 rounded-2xl bg-surface-secondary p-1">
          {key("volume_up", "Volume up", Plus)}
          <Tip label="Mute">
            <Button
              isIconOnly
              size="sm"
              variant={st()?.attributes.is_volume_muted === true ? "primary" : "ghost"}
              aria-label="Mute"
              isDisabled={dis() || !on()}
              onPress={() => void send("mute")}
            >
              <Icon icon={st()?.attributes.is_volume_muted === true ? VolumeX : Volume2} size={14} />
            </Button>
          </Tip>
          {key("volume_down", "Volume down", Minus)}
        </div>
        <div class="flex flex-1 flex-col items-center justify-center gap-2">
          <div class="flex gap-1.5">
            {COLORS.map(([c, bg]) => (
              <Tip label={prettify(c)}>
                <Button isIconOnly size="sm" variant="ghost" aria-label={`${prettify(c)} button`} isDisabled={dis() || !on()} onPress={() => void send(c)}>
                  <span class={["block size-3 rounded-full", bg]} aria-hidden="true" />
                </Button>
              </Tip>
            ))}
          </div>
          <div class="flex gap-1">
            {key("rewind", "Rewind", Rewind)}
            {key("play", "Play", Play)}
            {key("pause", "Pause", Pause)}
            {key("fast_forward", "Fast forward", FastForward)}
          </div>
        </div>
        <div class="flex flex-col items-center gap-1 rounded-2xl bg-surface-secondary p-1">
          {key("channel_up", "Channel up", ChevronUp)}
          <span class="py-1 text-[10px] font-semibold uppercase text-muted">CH</span>
          {key("channel_down", "Channel down", ChevronDown)}
        </div>
      </div>
      {() =>
        numbers() ? (
          <div class="grid grid-cols-3 gap-1.5" role="group" aria-label="Number pad">
            {["1", "2", "3", "4", "5", "6", "7", "8", "9"].map((n) => (
              <Button size="sm" variant="secondary" aria-label={`Number ${n}`} isDisabled={dis() || !on()} onPress={() => void send(n)}>
                {n}
              </Button>
            ))}
            <span />
            <Button size="sm" variant="secondary" aria-label="Number 0" isDisabled={dis() || !on()} onPress={() => void send("0")}>
              0
            </Button>
            <span />
          </div>
        ) : null
      }
    </div>
  );
}

/** Command grid; `editing` swaps presses for deletes. */
export function CommandGrid(props: { entityId: string; device?: string; columns?: number; editing?: boolean; compact?: boolean }) {
  const st = entity(props.entityId);
  const groups = computed(() => remoteCommands(st()).filter((g) => !props.device || g.device === props.device));
  const flash = signal("");
  const send = async (device: string, command: string) => {
    const key = `${device}/${command}`;
    flash.set(key);
    await remoteCall("send_command", {
      entity_id: props.entityId,
      ...(device ? { device } : {}),
      command,
    });
    setTimeout(() => flash() === key && flash.set(""), 250);
  };
  const remove = async (device: string, command: string) => {
    if (
      await remoteCall("delete_command", {
        entity_id: props.entityId,
        ...(device ? { device } : {}),
        command,
      })
    )
      toast.success(`Removed ${prettify(command)}`);
  };
  return (
    <div class="flex flex-col gap-3">
      {() => (!groups().length ? <p class="text-sm text-muted">No learned commands yet.</p> : null)}
      <For each={groups()} by={(g) => g.device}>
        {(g) => (
          <section class="flex flex-col gap-1.5" aria-label={g().device ? prettify(g().device) : "Commands"}>
            {!props.device && g().device && <h4 class="text-xs font-semibold uppercase tracking-wide text-muted">{prettify(g().device)}</h4>}
            <div
              class="grid gap-1.5"
              style={{
                "grid-template-columns": `repeat(${props.columns ?? 4}, minmax(0, 1fr))`,
              }}
            >
              {g().commands.map((cmd) => (
                <Button
                  size={props.compact ? "sm" : "md"}
                  variant={props.editing ? "danger-soft" : flash() === `${g().device}/${cmd}` ? "primary" : "secondary"}
                  class="h-14 w-full min-w-0 flex-col gap-1 px-1 text-[11px] leading-tight"
                  aria-label={props.editing ? `Remove ${prettify(cmd)}` : `Send ${prettify(cmd)}${g().device ? ` to ${prettify(g().device)}` : ""}`}
                  isDisabled={isUnavailable(st())}
                  onPress={() => (props.editing ? void remove(g().device, cmd) : void send(g().device, cmd))}
                >
                  <Icon icon={props.editing ? X : (commandIcon(cmd) ?? Dot)} size={16} />
                  <span class="max-w-full truncate">{prettify(cmd)}</span>
                </Button>
              ))}
            </div>
          </section>
        )}
      </For>
    </div>
  );
}

/** "Learn new command" dialog: names the device + command, then waits for the blaster to capture the code. */
export function LearnDialog(props: { entityId: string; open: ReturnType<typeof signal<boolean>>; device?: string }) {
  const st = entity(props.entityId);
  const devices = computed(() =>
    remoteCommands(st())
      .map((g) => g.device)
      .filter(Boolean),
  );
  const device = signal(props.device ?? "");
  const command = signal("");
  const timeout = signal("30");
  const learning = signal(false);
  const learn = async () => {
    const dev = device().trim().toLowerCase().replace(/\s+/g, "_");
    const cmd = command().trim().toLowerCase().replace(/\s+/g, "_");
    if (!dev || !cmd) {
      toast.warning("Name the device and the command");
      return;
    }
    learning.set(true);
    const ok = await remoteCall("learn_command", {
      entity_id: props.entityId,
      device: dev,
      command: cmd,
      timeout: Number(timeout()),
    });
    learning.set(false);
    if (ok) {
      toast.success(`Learned ${prettify(cmd)}`, {
        description: `Saved for ${prettify(dev)}.`,
      });
      command.set("");
    }
  };
  return (
    <Modal.Content isOpen={props.open} size="sm">
      <Modal.Header>
        <Modal.Heading>Learn a command</Modal.Heading>
      </Modal.Header>
      <Modal.Body>
        {() =>
          learning() ? (
            <div class="flex flex-col items-center gap-3 py-6 text-center" role="status" aria-live="polite">
              <Spinner size="lg" />
              <p class="font-medium">Point the remote at the blaster and press the button now</p>
              <p class="text-xs text-muted">Waiting up to {timeout()} s for the code…</p>
            </div>
          ) : (
            <form
              class="flex flex-col gap-4"
              onSubmit={(e) => {
                e.preventDefault();
                void learn();
              }}
            >
              <SuggestInput
                label="Device"
                mono={false}
                options={devices().map((d) => ({ id: d }))}
                placeholder="e.g. tv, aircon"
                value={device()}
                onChange={(v) => device.set(v)}
              />
              <TextField
                variant={FIELD}
                label="Command"
                value={command}
                placeholder="e.g. power, volume_up"
                autoComplete="off"
                isRequired
                autoFocus
                description="Lower case, spaces become underscores."
              />
              <Pick
                variant={FIELD}
                label="Wait for the code"
                items={[
                  { value: "15", label: "15 seconds" },
                  { value: "30", label: "30 seconds" },
                  { value: "60", label: "60 seconds" },
                ]}
                value={timeout}
              />
              <button type="submit" class="hidden" />
            </form>
          )
        }
      </Modal.Body>
      <Modal.Footer>
        <Button slot="close" variant="secondary">
          Done
        </Button>
        <Button variant="primary" isPending={learning()} onPress={() => void learn()}>
          <Icon icon={WandSparkles} size={16} />
          Learn
        </Button>
      </Modal.Footer>
    </Modal.Content>
  );
}

export function RemoteButtons(props: WidgetProps) {
  const st = entity(props.entityId);
  const tv = computed(() => isTvLayout(st()));
  const learnOpen = signal(false);
  const device = () => (typeof props.options.device === "string" && props.options.device ? props.options.device : undefined);
  const columns = () => Math.max(2, Math.min(6, Number(props.options.columns ?? (props.size === "small" ? 2 : 4)) || 4));
  return (
    <WidgetFrame entityId={props.entityId} size={props.size} widget="remote.buttons">
      <WidgetHeader
        entityId={props.entityId}
        showToggle={false}
        trailing={
          tv() ? undefined : (
            <Tip label="Learn a new command">
              <Button size="sm" variant="ghost" isIconOnly aria-label="Learn a new command" onPress={() => learnOpen.set(true)}>
                <Icon icon={Plus} size={16} />
              </Button>
            </Tip>
          )
        }
      />
      <Show
        when={tv()}
        fallback={
          <div class="max-h-[22rem] overflow-y-auto">
            <CommandGrid entityId={props.entityId} device={device()} columns={columns()} compact />
          </div>
        }
      >
        <TvRemote entityId={props.entityId} compact={props.size === "small"} />
      </Show>
      {() => (learnOpen() ? <LearnDialog entityId={props.entityId} open={learnOpen} device={device()} /> : null)}
    </WidgetFrame>
  );
}

export function RemotePanel(props: { entityId: string }) {
  const st = entity(props.entityId);
  const tv = computed(() => isTvLayout(st()));
  const learnOpen = signal(false);
  const editing = signal(false);
  return (
    <Show
      when={tv()}
      fallback={
        <div class="flex flex-col gap-4">
          <div class="flex flex-wrap gap-2">
            <Button variant="primary" size="sm" onPress={() => learnOpen.set(true)}>
              <Icon icon={WandSparkles} size={14} />
              Learn new command
            </Button>
            <Button variant={editing() ? "secondary" : "ghost"} size="sm" aria-pressed={editing() ? "true" : "false"} onPress={() => editing.update((v) => !v)}>
              <Icon icon={Trash2} size={14} />
              {editing() ? "Done removing" : "Remove commands"}
            </Button>
          </div>
          <CommandGrid entityId={props.entityId} columns={4} editing={editing()} />
          {() => (learnOpen() ? <LearnDialog entityId={props.entityId} open={learnOpen} /> : null)}
        </div>
      }
    >
      <TvRemote entityId={props.entityId} />
    </Show>
  );
}
