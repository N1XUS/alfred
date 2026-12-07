import { buttonVariants } from "@rivetjs/ui/button";
import { images } from "../images.gen.ts";
import { sourceAttrs } from "./Picture.tsx";

/**
 * Hero: one huge line, one action, then the real 3D home screen, feathered into the stage.
 * Art-directed <picture>: a tighter, sharper crop of the phone render below 768 px, so one image is fetched.
 */
export function Hero() {
  const desk = images["hero-house"];
  const phone = images["hero-house-mobile"];
  return (
    <section id="top" class="stage relative overflow-hidden pt-14 sm:pt-24">
      <div class="wrap text-center">
        <h1 class="t-hero hero-in mx-auto max-w-[11ch]" style={{ "--i": 0 }}>
          A home that runs itself.
        </h1>
        <p class="t-lead hero-in mx-auto mt-7" style={{ "--i": 1 }}>
          Alfred is a private smart-home hub for the Raspberry Pi. Say what you want, and it sets up the rest.
        </p>
        <div class="hero-in mt-9" style={{ "--i": 2 }}>
          <a href="#install" class={buttonVariants({ variant: "primary", size: "lg", class: "!h-12 !px-7 !text-base" })}>
            Get started
          </a>
        </div>
      </div>

      <div class="hero-shot hero-visual relative mx-auto mt-4 w-full max-w-[56rem] sm:mt-6">
        <picture>
          <source
            media="(max-width: 767px)"
            type="image/avif"
            srcSet={phone.avif}
            {...sourceAttrs({ sizes: "100vw", width: phone.width, height: phone.height })}
          />
          <source
            media="(max-width: 767px)"
            type="image/webp"
            srcSet={phone.webp}
            {...sourceAttrs({ sizes: "100vw", width: phone.width, height: phone.height })}
          />
          <source type="image/avif" srcSet={desk.avif} {...sourceAttrs({ sizes: "56rem" })} />
          <source type="image/webp" srcSet={desk.webp} {...sourceAttrs({ sizes: "56rem" })} />
          <img
            src={desk.src}
            width={desk.width}
            height={desk.height}
            alt="Alfred home screen: a 3D model of the ground floor with each room's temperature."
            fetchPriority="high"
            decoding="async"
          />
        </picture>
      </div>
    </section>
  );
}
