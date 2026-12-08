import { CopyCode } from "./CopyCode.tsx";

// Must match GITHUB_REPO that scripts/release.sh publishes to.
const GITHUB_REPO = "N1XUS/alfred";
const INSTALL_COMMAND = `curl -fsSL https://github.com/${GITHUB_REPO}/releases/latest/download/install.sh | sudo sh`;

const steps = [
  { title: "Flash Raspberry Pi OS", body: "Use Raspberry Pi Imager, turn on SSH, and boot the Pi on your network." },
  {
    title: "Run the installer",
    body: "Over SSH, one command installs Alfred as a service that starts with the Pi.",
    code: INSTALL_COMMAND,
  },
  { title: "Open Alfred", body: "From any device at home, open this address and create your account.", code: "http://alfred.local:8123" },
];

/** Closing chapter on the clay surface: a real sequence, so the steps are numbered. */
export function Install() {
  return (
    <section id="install" class="chapter expand bg-clay" style={{ "--seam": "var(--seam-plain)" }}>
      <div class="wrap grid gap-14 lg:grid-cols-[1fr_1.15fr] lg:gap-20">
        <div>
          <h2 class="t-h2 ink max-w-[8ch]">Get started.</h2>
          <p class="t-lead mt-6">You need a Raspberry Pi, a power supply and an SD card. Three steps, no soldering.</p>
        </div>
        <div>
          <ol class="space-y-10">
            {steps.map((step, i) => (
              <li class="grid grid-cols-[auto_1fr] gap-x-5 sm:gap-x-7">
                <span class="tabular font-display text-[clamp(2.5rem,6vw,3.75rem)] leading-[0.85] font-light tracking-[-0.04em] opacity-70">
                  {i + 1}
                </span>
                <div class="min-w-0">
                  <h3 class="t-h3 !text-[1.375rem]">{step.title}</h3>
                  <p class="t-body mt-2">{step.body}</p>
                  {step.code ? <CopyCode code={step.code} /> : null}
                </div>
              </li>
            ))}
          </ol>
          <p class="mt-10 text-sm text-muted">The install command is a placeholder until the installer is published.</p>
        </div>
      </div>
    </section>
  );
}
