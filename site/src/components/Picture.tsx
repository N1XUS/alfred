import { images, type ImageName } from "../images.gen.ts";

/**
 * `sizes`, `width` and `height` on <source> are valid HTML (art direction needs per-source dimensions) but missing
 * from the JSX types: spread them in as plain attributes.
 */
export const sourceAttrs = (attrs: { sizes: string; width?: number; height?: number }) => attrs as {};

/** Responsive AVIF/WebP image from the optimized set (scripts/optimize-images.mjs), sized to avoid layout shift. */
export function Picture(props: { name: ImageName; alt: string; sizes: string; class?: string; imgClass?: string; priority?: boolean }) {
  const img = images[props.name];
  return (
    <picture class={props.class}>
      <source type="image/avif" srcSet={img.avif} {...sourceAttrs({ sizes: props.sizes })} />
      <source type="image/webp" srcSet={img.webp} {...sourceAttrs({ sizes: props.sizes })} />
      <img
        src={img.src}
        alt={props.alt}
        width={img.width}
        height={img.height}
        sizes={props.sizes}
        class={props.imgClass}
        loading={props.priority ? "eager" : "lazy"}
        fetchPriority={props.priority ? "high" : "auto"}
        decoding={props.priority ? "sync" : "async"}
      />
    </picture>
  );
}
