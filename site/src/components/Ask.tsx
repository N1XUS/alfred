import { Icon } from "@rivetjs/kit/icon";
import { ArrowUp, Check, Sparkles } from "lucide";

const done = [
  "Boiler room: Shelly relay switches the gas boiler",
  "9 rooms get a thermostat and a target",
  "Night setback to 18° from 23:00",
];
const prompts = ["Turn off everything when we leave", "Make the living room cosier", "How much did heating cost today?"];

/** Chapter "Just ask": the statement, then one large illustrated conversation (HTML, not a screenshot). */
export function Ask() {
  return (
    <section id="ask" class="chapter bg-tint">
      <div class="wrap">
        <h2 class="t-h2 ink max-w-[12ch]">Just ask.</h2>
        <p class="t-lead mt-6">
          Describe your home in plain words. Alfred finds the devices, writes the automations and tells you what changed.
        </p>

        <figure class="card chat mt-12 p-5 sm:mt-16 sm:p-9 lg:p-12" aria-label="Example conversation with Alfred">
          <div class="say flex justify-end" style={{ "--i": 0 }}>
            <p class="bubble-user max-w-[90%] px-5 py-3.5 font-display text-[clamp(1.125rem,2.6vw,1.75rem)] leading-snug font-medium tracking-[-0.02em]">
              Set up heating: gas boiler on the Shelly relay
            </p>
          </div>
          <div class="say mt-8 flex gap-3 sm:gap-4" style={{ "--i": 1 }}>
            <span class="mt-0.5 grid size-9 shrink-0 place-items-center rounded-full bg-accent/12 text-accent">
              <Icon icon={Sparkles} size={18} />
            </span>
            <div class="min-w-0 text-[1.0625rem]">
              <p>Done. Heating runs on the boiler relay, and every room has a target.</p>
              <ul class="mt-4 space-y-2.5">
                {done.map((line, i) => (
                  <li class="say flex items-start gap-2.5 text-muted" style={{ "--i": 2 + i }}>
                    <Icon icon={Check} size={17} class="mt-[3px] shrink-0 text-[var(--ok)]" />
                    <span>{line}</span>
                  </li>
                ))}
              </ul>
            </div>
          </div>
          <div class="mt-10 flex gap-2 overflow-hidden [mask-image:linear-gradient(90deg,#000_80%,transparent)]">
            {prompts.map((p) => (
              <span class="chip">{p}</span>
            ))}
          </div>
          <div class="mt-3 flex items-center justify-between rounded-2xl border border-[color-mix(in_oklab,var(--foreground)_9%,transparent)] bg-background py-3 ps-5 pe-3">
            <span class="text-[1rem] text-muted">Ask Alfred anything about your home…</span>
            <span class="grid size-9 place-items-center rounded-full bg-accent text-accent-foreground">
              <Icon icon={ArrowUp} size={17} />
            </span>
          </div>
          <figcaption class="sr-only">Illustration of the Alfred assistant setting up heating from one sentence.</figcaption>
        </figure>

        <p class="t-body mt-8">
          Works with Claude, OpenAI or a local Ollama model. Other AI apps can reach your home through Alfred's MCP server.
        </p>
      </div>
    </section>
  );
}
