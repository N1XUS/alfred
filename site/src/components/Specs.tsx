import { Picture } from "./Picture.tsx";

const specs = [
  { term: "Hardware", detail: "Raspberry Pi 2 or newer, or any Linux machine" },
  { term: "Memory", detail: "1 GB RAM" },
  { term: "Software", detail: "One self-contained binary, written in Rust" },
  { term: "Storage", detail: "Local database, written in batches to spare SD cards" },
  { term: "App", detail: "Installable web app for iPhone, Android and desktop" },
  { term: "Look", detail: "Light and dark themes" },
  { term: "Assistant", detail: "Claude, OpenAI or local Ollama; MCP server for other AI apps" },
  { term: "Away from home", detail: "Built-in tunnel to a relay you host, or Tailscale" },
  { term: "Automations", detail: "Imports Home Assistant automations, scripts and scenes" },
];

/** Specs: a two-column definition grid next to the phone photo. */
export function Specs() {
  return (
    <section id="specs" class="section bg-tint">
      <div class="wrap">
        <h2 class="t-h2 ink">Small hub. Short list.</h2>
        <div class="mt-12 grid items-start gap-14 lg:grid-cols-[1fr_0.8fr] lg:gap-20">
          <dl class="grid gap-x-10 sm:grid-cols-2">
            {specs.map((s) => (
              <div class="border-t border-separator py-5">
                <dt class="text-sm text-muted">{s.term}</dt>
                <dd class="mt-1.5 text-[1.0625rem] leading-snug font-medium">{s.detail}</dd>
              </div>
            ))}
          </dl>
          <Picture
            name="phone"
            sizes="(min-width: 1024px) 40vw, 92vw"
            class="reveal block overflow-hidden rounded-[1.75rem]"
            imgClass="photo aspect-[4/3]"
            alt="Illustration: a phone on a linen tablecloth showing a cut-away model of a two-storey house."
          />
        </div>
      </div>
    </section>
  );
}
