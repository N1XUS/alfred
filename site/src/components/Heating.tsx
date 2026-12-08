import { Icon } from "@rivetjs/kit/icon";
import { Sparkles } from "lucide";
import { Picture } from "./Picture.tsx";

type Block = { from: number; to: number; soft?: boolean };
const rows: { label: string; blocks: Block[] }[] = [
  {
    label: "Floor heating",
    blocks: [
      { from: 4.5, to: 7 },
      { from: 16, to: 17.5, soft: true },
    ],
  },
  {
    label: "Hot water",
    blocks: [
      { from: 2, to: 3.5 },
      { from: 14, to: 15, soft: true },
    ],
  },
  {
    label: "Buffer tank",
    blocks: [
      { from: 1, to: 4.5 },
      { from: 13, to: 15.5 },
    ],
  },
];
const expensive: Block[] = [
  { from: 7, to: 10 },
  { from: 17.5, to: 21 },
];
const ticks = ["00", "06", "12", "18", "24"];

/**
 * Chapter "Heating that plans ahead": the signature reading (21°, at poster size), then the room it describes,
 * with an illustrated 24 h plan (HTML) laid over the photo.
 */
export function Heating() {
  return (
    <section id="heating" class="chapter pb-0 md:pb-0">
      <div class="wrap">
        <h2 class="t-h2 ink max-w-[11ch]">Heating that plans ahead.</h2>

        <div class="mt-12 grid items-end gap-6 md:mt-16 md:grid-cols-[auto_1fr] md:gap-14">
          <p class="t-number text-accent" aria-label="21 degrees">
            <span class="count" aria-hidden="true">
              <span class="count__n">21</span>°
            </span>
          </p>
          <div class="max-w-[26rem] pb-2 md:pb-6">
            <p class="flex items-center gap-2.5 text-sm font-medium">
              <span class="live-dot" aria-hidden="true" />
              Living room, 07:00
            </p>
            <p class="t-lead mt-3 !text-foreground">
              Warm when you wake up. Alfred ran the floor heating from 04:30, while power was cheap.
            </p>
          </div>
        </div>
      </div>

      <div class="relative mt-12 sm:mt-16">
        <Picture
          name="heat"
          sizes="100vw"
          class="parallax dawn block"
          imgClass="photo aspect-[4/3] sm:aspect-[21/9] max-h-[88svh]"
          alt="A calm living room at sunrise, with a faint warm glow rising from the floor."
        />

        <figure
          class="card plan-card relative z-10 mx-5 -mt-20 p-5 sm:absolute sm:right-[5%] sm:bottom-[8%] sm:mx-0 sm:mt-0 sm:w-[min(30rem,50%)] sm:p-6"
          aria-label="Example heating plan for the next 24 hours"
        >
          <div class="flex items-baseline justify-between gap-4">
            <p class="font-display text-lg font-semibold tracking-tight">Next 24 hours</p>
            <p class="chip tabular !py-1 text-[0.8125rem] text-[var(--ok)]">saves €1.84 today</p>
          </div>
          <div class="mt-5 space-y-3">
            {rows.map((row, r) => (
              <div class="grid grid-cols-[6.5rem_1fr] items-center gap-3 text-[0.8125rem]">
                <span class="text-muted">{row.label}</span>
                <div class="plan-track">
                  {expensive.map((b) => (
                    <span class="plan-price" style={{ "--from": b.from, "--to": b.to }} />
                  ))}
                  {row.blocks.map((b, j) => (
                    <span class={["plan-block", b.soft && "plan-block--soft"]} style={{ "--from": b.from, "--to": b.to, "--i": r + j * 3 }} />
                  ))}
                </div>
              </div>
            ))}
            <div class="grid grid-cols-[6.5rem_1fr] gap-3 text-[0.6875rem] text-muted">
              <span>Peak price hatched</span>
              <div class="tabular flex justify-between">
                {ticks.map((t) => (
                  <span>{t}</span>
                ))}
              </div>
            </div>
          </div>
          <p class="mt-5 flex gap-2.5 border-t border-separator pt-4 text-[0.9375rem] leading-snug">
            <Icon icon={Sparkles} size={16} class="mt-[3px] shrink-0 text-accent" />
            <span>Floor on 04:30–07:00 so the living room is 21° at 07:00, before the morning price rise.</span>
          </p>
          <figcaption class="sr-only">Illustration of a heating plan in Alfred.</figcaption>
        </figure>
      </div>

      <div class="wrap pt-12 pb-[clamp(5.5rem,12vw,9rem)] sm:pt-16">
        <p class="t-lead">
          It learns how each room warms and cools, plans heat, hot water and buffer tanks a day ahead, and shows what it saved against a
          plain thermostat.
        </p>
      </div>
    </section>
  );
}
