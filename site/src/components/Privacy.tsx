import { Picture } from "./Picture.tsx";

/**
 * Chapter "Private by design": full-bleed hub photo; on wide screens the statement sits on the empty wall.
 */
export function Privacy() {
  return (
    <section id="privacy" class="relative">
      <Picture
        name="hub"
        sizes="100vw"
        class="parallax block"
        imgClass="photo aspect-[4/3] object-[18%_50%] lg:aspect-auto lg:h-[100svh] lg:min-h-[40rem] lg:object-[30%_50%]"
        alt="A Raspberry Pi in a white case on an oak shelf against a warm plaster wall."
      />
      <div class="lg:absolute lg:inset-0 lg:flex lg:items-start lg:pt-[max(5.5rem,11vh)]">
        <div class="wrap py-[clamp(4rem,10vw,6rem)] lg:py-0">
          <div class="lg:ms-auto lg:w-[44%] lg:max-w-[34rem]">
            <h2 class="t-h2 ink lg:text-[oklch(0.26_0.02_50)]">Private by design.</h2>
            <p class="t-lead mt-6 lg:text-[oklch(0.36_0.025_50)]">
              Alfred runs on a Raspberry Pi in your home, with no cloud account. Apple Home and Siri work through its built-in HomeKit
              bridge.
            </p>
            <p class="t-lead mt-6 lg:text-[oklch(0.36_0.025_50)]">
              If you connect a cloud AI, your message goes to that provider, along with what the assistant looks up to answer it. Settings
              shows exactly what is sent. With a local model, nothing leaves.
            </p>
          </div>
        </div>
      </div>
    </section>
  );
}
