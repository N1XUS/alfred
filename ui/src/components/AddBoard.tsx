// i18n: strict
// "Add an ESP32 board" (admins): plugged into this computer, not into the hub. Alfred recognises it, saves what is on
// it, installs its firmware, connects it to Wi-Fi and hands over to the ESPHome setup flow, which pairs with it.
// Nothing is written before the user presses Install. Design: docs/design/esp32-setup.md.
import { Icon } from "@rivetjs/kit/icon";
import { signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import type { Content } from "@rivetjs/runtime/jsx-runtime";
import { Alert } from "@rivetjs/ui/alert";
import { Button } from "@rivetjs/ui/button";
import { Input } from "@rivetjs/ui/input";
import { Modal } from "@rivetjs/ui/modal";
import { ProgressBar } from "@rivetjs/ui/progress-bar";
import { Spinner } from "@rivetjs/ui/spinner";
import { Switch } from "@rivetjs/ui/switch";
import { CircleCheck, CircuitBoard } from "lucide";
import { api } from "../api/client.ts";
import { boardFirmware, boardImage } from "../api/esphome.ts";
import { addBoardOpen } from "../lib/addDevice.ts";
import { firmwareFor, fitsBoard, type Catalog } from "../lib/esp/boards.ts";
import { WifiRefused, type Improv, type Network } from "../lib/esp/improv.ts";
import { canUseUsb, choosePort, Loader, runsAlfred, saveFile, started } from "../lib/esp/usb.ts";
import { locale, t } from "../lib/i18n.ts";
import { FIELD } from "./common.tsx";
import { Pick } from "./Pick.tsx";
import { SetupFlow } from "./SetupFlow.tsx";

type Step =
  | { at: "plug" }
  | { at: "busy"; text: string; hint?: string; part?: () => number; cancel?: () => void }
  | { at: "has" }
  | { at: "found" }
  | { at: "saved"; file: string }
  | { at: "picture" }
  | { at: "wifi" }
  | { at: "restored" }
  | { at: "pair"; host: string }
  | { at: "failed"; text: string };

const OTHER = "\u0000other";
const mb = (bytes: number) => `${bytes / 1024 / 1024} MB`; // i18n-ignore (unit)

function Note(props: { status: "default" | "warning" | "danger"; children: Content }) {
  return (
    <Alert status={props.status}>
      <Alert.Indicator />
      <Alert.Content>
        <Alert.Description>{props.children}</Alert.Description>
      </Alert.Content>
    </Alert>
  );
}

function Board() {
  const step = signal<Step>({ at: "plug" });
  const secureUrl = signal("");
  const usb = signal(true);
  const catalog = signal<Catalog | null>(null);
  const language = signal("en");
  const backup = signal(true);
  const nets = signal<Network[]>([]);
  const network = signal("");
  const otherName = signal("");
  const password = signal("");
  const wifiError = signal("");

  // Handles, not shown: the board while it is in its loader, or while its own firmware runs.
  let port: SerialPort | null = null;
  let loader: Loader | null = null;
  let improv: Improv | null = null;
  let gone = false;
  /** It was only recognised by looks: ask whether its screen works. */
  let unsure = false;

  /** While it is written, nothing may restart it. */
  let writing = false;
  const write = async (image: Uint8Array, progress: (part: number) => void) => {
    const stay = (e: BeforeUnloadEvent) => e.preventDefault();
    writing = true;
    window.addEventListener("beforeunload", stay);
    try {
      await loader!.write(image, progress);
    } finally {
      writing = false;
      window.removeEventListener("beforeunload", stay);
    }
  };

  const letGo = async () => {
    if (writing) return;
    const [l, i] = [loader, improv];
    loader = improv = null;
    await l?.restart();
    await i?.close();
  };
  clientEffect(() => {
    usb.set(canUseUsb());
    language.set(locale() === "uk" ? "uk" : "en");
    if (!window.isSecureContext) {
      const h = location.hostname.includes(":") ? `[${location.hostname}]` : location.hostname;
      api.tlsStatus().then((s) => s.enabled && secureUrl.set(`https://${h}:${s.port}${location.pathname}${location.hash}`), () => undefined);
    }
    boardFirmware().then((c) => catalog.set(c), () => catalog.set({}));
    return () => {
      gone = true;
      void letGo();
    };
  });

  /** Run one part; whatever goes wrong ends in words the user can act on. */
  const run = async (work: () => Promise<void>, words: string) => {
    try {
      await work();
    } catch (e) {
      console.warn("board:", e);
      await letGo();
      if (!gone) step.set({ at: "failed", text: words });
    }
  };

  const look = () =>
    run(async () => {
      step.set({ at: "busy", text: t("devices.board.looking"), hint: t("devices.board.looking_hint") });
      loader = await Loader.open(port!);
      if (gone) return letGo();
      step.set({ at: "found" });
    }, t("devices.board.no_answer"));

  const choose = () =>
    run(async () => {
      port = await choosePort();
      if (!port) return;
      step.set({ at: "busy", text: t("devices.board.looking"), hint: t("devices.board.looking_hint") });
      if (await runsAlfred(port)) step.set({ at: "has" });
      else await look();
    }, t("devices.board.no_answer"));

  const picked = () => {
    const s = loader?.seen;
    const c = catalog();
    return s && c ? firmwareFor(s.board, s.chip, language(), c) : undefined;
  };

  const save = () =>
    run(async () => {
      const part = signal(0);
      let stop = false;
      step.set({ at: "busy", text: t("devices.board.saving"), hint: t("devices.board.saving_hint"), part, cancel: () => (stop = true) });
      const all = await loader!.copy((p) => part.set(p), () => stop || gone);
      if (gone) return letGo();
      if (!all) return void step.set({ at: "found" });
      const file = `esp32-${loader!.seen.mac.replaceAll(":", "")}-${new Date().toISOString().slice(0, 10)}.bin`;
      saveFile(all, file);
      step.set({ at: "saved", file });
    }, t("devices.board.lost"));

  /** Firmware `id` onto the board, then wait for it to come up. */
  const install = (id: string | undefined) =>
    run(async () => {
      const part = signal(0);
      step.set({ at: "busy", text: t("devices.board.installing"), hint: t("devices.board.do_not_unplug"), part });
      unsure = !!loader!.seen.board?.ask && id !== loader!.seen.chip;
      const image = await boardImage(id!);
      await write(image, (p) => part.set(p));
      await loader!.restart();
      loader = null;
      await wake(unsure ? "picture" : "wifi");
    }, t("devices.board.lost"));

  const wake = async (next: "picture" | "wifi") => {
    step.set({ at: "busy", text: t("devices.board.starting") });
    try {
      improv = await started(port!);
    } catch {
      if (!gone) step.set({ at: "failed", text: t("devices.board.silent") });
      return;
    }
    if (gone) return letGo();
    if (next === "picture") step.set({ at: "picture" });
    else await wifi();
  };

  const wifi = async () => {
    const host = await improv!.address();
    if (host) return pair(host);
    step.set({ at: "busy", text: t("devices.board.looking_wifi") });
    const list = await improv!.networks().catch((): Network[] => []);
    if (gone) return;
    nets.set(list);
    network.set(list[0]?.name ?? OTHER);
    step.set({ at: "wifi" });
  };

  const pair = async (host: string) => {
    await letGo();
    if (!gone) step.set({ at: "pair", host });
  };

  const join = async () => {
    const name = network() === OTHER ? otherName().trim() : network();
    if (!name) return;
    wifiError.set("");
    step.set({ at: "busy", text: t("devices.board.connecting", { name }) });
    try {
      const host = await improv!.connect(name, password());
      if (!host) throw new Error("no address");
      password.set("");
      await pair(host);
    } catch (e) {
      if (gone) return;
      wifiError.set(t(e instanceof WifiRefused ? "devices.board.wifi_refused" : "devices.board.wifi_failed"));
      step.set({ at: "wifi" });
    }
  };

  /** No picture: this board is another one than it looked like. */
  const noPicture = () =>
    run(async () => {
      await letGo();
      step.set({ at: "busy", text: t("devices.board.looking") });
      loader = await Loader.open(port!);
      if (gone) return letGo();
      await install(loader.seen.chip);
    }, t("devices.board.no_answer"));

  const restore = async (file: File | undefined) => {
    if (!file || !loader) return;
    const data = new Uint8Array(await file.arrayBuffer());
    const { chip, flash } = loader.seen;
    if (!fitsBoard(data, chip, flash)) return void step.set({ at: "failed", text: t("devices.board.wrong_file") });
    await run(async () => {
      const part = signal(0);
      step.set({ at: "busy", text: t("devices.board.restoring"), hint: t("devices.board.do_not_unplug"), part });
      await write(data, (p) => part.set(p));
      await letGo();
      step.set({ at: "restored" });
    }, t("devices.board.lost"));
  };

  const close = () => addBoardOpen.set(false);
  const again = async () => {
    await letGo();
    step.set({ at: "plug" });
  };

  const body = (): Content => {
    const s = step();
    if (s.at === "plug")
      return secureUrl() ? (
        <>
          <Note status="warning">{t("devices.board.not_secure")}</Note>
          <a class="self-start text-sm font-medium text-accent hover:underline" href={secureUrl()}>{t("devices.board.open_secure")}</a>
        </>
      ) : !usb() ? (
        <Note status="warning">{t("devices.board.no_usb")}</Note>
      ) : (
        <>
          <p class="text-sm text-muted">{t("devices.board.plug")}</p>
          {catalog() && !Object.keys(catalog()!).length && <Note status="warning">{t("devices.board.no_firmware")}</Note>}
        </>
      );
    if (s.at === "busy")
      return (
        <div class="flex flex-col items-center gap-3 py-6 text-center" role="status">
          {s.part ? (
            <ProgressBar aria-label={s.text} value={Math.round(s.part() * 100)}>
              <ProgressBar.Track>
                <ProgressBar.Fill />
              </ProgressBar.Track>
            </ProgressBar>
          ) : (
            <Spinner />
          )}
          <p class="text-sm font-medium text-foreground">{s.text}</p>
          {s.hint && <p class="text-xs text-muted">{s.hint}</p>}
        </div>
      );
    if (s.at === "has") return <p class="text-sm text-foreground">{t("devices.board.has")}</p>;
    if (s.at === "found") {
      const seen = loader!.seen;
      const b = seen.board;
      const several = typeof b?.firmware === "object";
      return (
        <>
          <div class="flex items-center gap-3">
            <span class="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-soft-foreground">
              <Icon icon={CircuitBoard} size={20} />
            </span>
            <div class="min-w-0">
              <p class="text-sm font-medium text-foreground">{b ? t(`devices.board.is_${b.id}`) : t("devices.board.plain", { chip: seen.chipName })}</p>
              <p class="text-xs text-muted">{b ? t("devices.board.memory", { chip: seen.chipName, size: mb(seen.flash) }) : t("devices.board.plain_hint")}</p>
            </div>
          </div>
          {seen.wrongSocket ? (
            <Note status="warning">{t("devices.board.other_socket")}</Note>
          ) : !picked() ? (
            <Note status="warning">{Object.keys(catalog() ?? {}).length ? t("devices.board.unknown_chip", { chip: seen.chipName }) : t("devices.board.no_firmware")}</Note>
          ) : (
            <>
              {several && (
                <Pick
                  label={t("devices.board.language")}
                  value={language}
                  items={[
                    { value: "en", label: "English" }, // i18n-ignore (language name)
                    { value: "uk", label: "Українська" }, // i18n-ignore (language name)
                  ]}
                />
              )}
              <Note status="warning">{t("devices.board.erases")}</Note>
            </>
          )}
          <div>
            <Switch isSelected={backup} label={t("devices.board.backup")} />
            <p class="mt-1 text-xs text-muted">{t("devices.board.backup_hint")}</p>
          </div>
          <label class="cursor-pointer self-start text-sm font-medium text-accent focus-within:underline hover:underline">
            {t("devices.board.restore")}
            <input type="file" accept=".bin" class="sr-only" onChange={(e) => void restore(e.currentTarget.files?.[0])} />
          </label>
        </>
      );
    }
    if (s.at === "saved")
      return (
        <>
          <p class="text-sm text-foreground">{t("devices.board.saved", { file: s.file })}</p>
          <p class="text-xs text-muted">{t("devices.board.backup_hint")}</p>
          {picked() && !loader!.seen.wrongSocket && <Note status="warning">{t("devices.board.erases")}</Note>}
        </>
      );
    if (s.at === "picture") return <p class="text-sm text-foreground">{t("devices.board.picture")}</p>;
    if (s.at === "wifi")
      return (
        <form
          class="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void join();
          }}
        >
          <p class="text-sm text-muted">{t("devices.board.wifi_hint")}</p>
          {() => (wifiError() ? <Note status="danger">{wifiError()}</Note> : null)}
          <Pick
            label={t("devices.board.network")}
            value={network}
            items={[...nets().map((n) => ({ value: n.name, label: n.name })), { value: OTHER, label: t("devices.board.network_other") }]}
          />
          {() =>
            network() === OTHER ? (
              <label class="flex flex-col gap-1.5">
                <span class="text-sm font-medium text-foreground">{t("devices.board.network_name")}</span>
                <Input variant={FIELD} value={() => otherName()} onInput={(e) => otherName.set(e.currentTarget.value)} autoComplete="off" />
              </label>
            ) : null
          }
          <label class="flex flex-col gap-1.5">
            <span class="text-sm font-medium text-foreground">{t("devices.board.password")}</span>
            <Input variant={FIELD} type="password" value={() => password()} onInput={(e) => password.set(e.currentTarget.value)} autoComplete="off" />
          </label>
          <button type="submit" class="hidden" />
        </form>
      );
    if (s.at === "restored")
      return (
        <div class="flex flex-col items-center gap-2 py-6 text-center">
          <Icon icon={CircleCheck} size={32} class="text-success" />
          <p class="text-sm font-medium text-foreground">{t("devices.board.restored")}</p>
        </div>
      );
    return s.at === "failed" ? <Note status="danger">{s.text}</Note> : null;
  };

  const actions = (): Content => {
    const s = step();
    const cancel = (
      <Button variant="secondary" onPress={close}>
        {t("common.action.cancel")}
      </Button>
    );
    const main = (text: string, onPress: () => void, isDisabled = false) => (
      <Button variant="primary" isDisabled={isDisabled} onPress={onPress}>
        {text}
      </Button>
    );
    switch (s.at) {
      case "plug":
        return [cancel, main(t("devices.board.choose"), () => void choose(), !usb() || !!secureUrl())];
      case "busy":
        return s.cancel ? (
          <Button variant="secondary" onPress={s.cancel}>
            {t("common.action.cancel")}
          </Button>
        ) : null;
      case "has":
        return [
          <Button variant="secondary" onPress={() => void look()}>
            {t("devices.board.install_again")}
          </Button>,
          main(t("common.action.continue"), () => void run(() => wake("wifi"), t("devices.board.silent"))),
        ];
      case "found": {
        const ready = !!picked() && !loader!.seen.wrongSocket;
        if (backup()) return [cancel, main(t("devices.board.save"), () => void save())];
        return [cancel, main(t("devices.board.install"), () => void install(picked()), !ready)];
      }
      case "saved": {
        const ready = !!picked() && !loader!.seen.wrongSocket;
        return ready ? [cancel, main(t("devices.board.install"), () => void install(picked()))] : main(t("common.action.done"), close);
      }
      case "picture":
        return [
          <Button variant="secondary" onPress={() => void noPicture()}>
            {t("devices.board.no")}
          </Button>,
          main(t("devices.board.yes"), () => void run(wifi, t("devices.board.lost"))),
        ];
      case "wifi":
        return [cancel, main(t("devices.board.connect"), () => void join())];
      case "restored":
        return main(t("common.action.done"), close);
      case "failed":
        return [cancel, main(t("devices.board.again"), () => void again())];
      default:
        return null;
    }
  };

  return (
    <>
      {() => {
        const s = step();
        return s.at === "pair" ? (
          <SetupFlow handler="esphome" prefill={{ host: s.host }} skipFirst onDone={close} />
        ) : (
          <>
            <Modal.Body class="flex flex-col gap-4">{body}</Modal.Body>
            <Modal.Footer>{actions}</Modal.Footer>
          </>
        );
      }}
    </>
  );
}

/** Mounted on the first open (Shell) and kept, so closing animates. */
export function AddBoardSheet() {
  return (
    <Modal.Content isOpen={addBoardOpen} size="md" scroll="inside" isDismissable={false} isKeyboardDismissDisabled closeButton={false}>
      <Modal.Header>
        <Modal.Heading>{t("devices.board.title")}</Modal.Heading>
      </Modal.Header>
      <Board />
    </Modal.Content>
  );
}
