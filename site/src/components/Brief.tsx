import { Icon } from "@rivetjs/kit/icon";
import { Flame, Hand, MessageCircle, Sparkles, Undo2, Workflow } from "lucide";

type Item = { icon: typeof Workflow; text: string; why: string; undone?: boolean; learned?: boolean };
const items: Item[] = [
  { icon: Workflow, text: "Closed the living-room blinds", why: "19:42 · At sunset" },
  { icon: MessageCircle, text: "Warmed the bathroom to 23°", why: "19:05 · You asked: “warm the bathroom for a bath”" },
  { icon: Sparkles, text: "Turned on the hall light", why: "18:31 · A routine Alfred learned", learned: true, undone: true },
  { icon: Workflow, text: "Started the dishwasher", why: "13:10 · While power was cheap" },
];

/**
 * Chapter "Every move, explained": an illustrated brief card (HTML, not a screenshot) in which one item gets undone as
 * it scrolls by, plus the evening summary as a phone notification.
 */
export function Brief() {
  return (
    <section id="brief" class="chapter">
      <div class="wrap">
        <div class="flex flex-col gap-8 md:flex-row md:items-end md:justify-between">
          <h2 class="t-h2 ink max-w-[10ch]">Every move, explained.</h2>
          <p class="t-lead md:mb-2 md:max-w-[26rem]">
            Alfred lists what it did and why. One tap puts it back. Undo the same thing twice and it asks you, instead of guessing.
          </p>
        </div>

        <div class="brief-stage mt-12 grid items-start gap-8 sm:mt-16 lg:grid-cols-[1.25fr_1fr] lg:gap-14">
          <figure class="card p-5 sm:p-7" aria-label="Illustration: Alfred's daily brief with four things it did, one undone">
            <p class="font-display text-lg font-semibold tracking-tight">What Alfred did</p>
            <p class="mt-0.5 text-sm text-muted">4 things today, 1 you asked for.</p>

            <p class="brief-line mt-5 flex gap-3 text-[0.9375rem] leading-snug" style={{ "--i": 0 }}>
              <Icon icon={Flame} size={17} class="mt-0.5 shrink-0 text-[var(--heat)]" />
              <span>
                Heating cost €0.84 today, <span class="text-[var(--ok)]">€0.31 less</span> than keeping every room at its target.
              </span>
            </p>

            <ul class="mt-3 divide-y divide-separator">
              {items.map((it, i) => (
                <li class={["brief-line flex items-start gap-3 py-3.5", it.undone && "brief-undo"]} style={{ "--i": i + 1 }}>
                  <Icon icon={it.icon} size={17} class={["mt-0.5 shrink-0", it.learned ? "text-accent" : "text-muted"]} />
                  <div class="min-w-0 flex-1">
                    <p class="brief-text relative w-fit text-[0.9375rem] leading-snug">{it.text}</p>
                    <p class="mt-0.5 text-[0.8125rem] leading-snug text-muted tabular">{it.why}</p>
                  </div>
                  <span class="brief-undo-btn chip !gap-1.5 !px-3 !py-1 text-[0.8125rem]">
                    <Icon icon={Undo2} size={13} />
                    Undo
                  </span>
                </li>
              ))}
            </ul>

            <div class="brief-line brief-ask mt-2 rounded-2xl p-4" style={{ "--i": 5 }}>
              <p class="flex gap-3 text-[0.9375rem] leading-snug">
                <Icon icon={Hand} size={17} class="mt-0.5 shrink-0 text-accent" />
                <span>You undid “Hall light at dusk” twice this week. Pause it, or tell Alfred what to change?</span>
              </p>
              <div class="mt-3 flex flex-wrap gap-2 pl-[29px]">
                <span class="chip text-[0.8125rem]">Pause it</span>
                <span class="chip text-[0.8125rem]">Tell Alfred what to change</span>
                <span class="chip pill--quiet text-[0.8125rem]">Keep it</span>
              </div>
            </div>
            <figcaption class="sr-only">Illustration of the daily brief in Alfred.</figcaption>
          </figure>

          <figure class="brief-evening flex flex-col gap-5 lg:sticky lg:top-24" aria-label="Illustration: the evening summary as a phone notification">
            <div class="notif">
              <img src="/icon.svg" alt="" width="36" height="36" class="size-9 shrink-0 rounded-[0.6rem]" loading="lazy" />
              <div class="min-w-0">
                <p class="flex items-baseline justify-between gap-3 text-[0.8125rem]">
                  <span class="font-semibold">Today at home</span>
                  <span class="text-muted tabular">20:00</span>
                </p>
                <p class="mt-0.5 text-[0.875rem] leading-snug">
                  Alfred did 4 things today, 1 on request. Heating cost €0.84, €0.31 less than keeping every room at its target.
                </p>
              </div>
            </div>
            <p class="t-body max-w-[24rem]">
              Every evening, one short summary on your phone through ntfy, Telegram or Pushover. Quiet days send nothing.
            </p>
            <figcaption class="sr-only">Illustration of Alfred's evening summary notification.</figcaption>
          </figure>
        </div>
      </div>
    </section>
  );
}
