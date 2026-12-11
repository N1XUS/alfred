// Unit tests for the gradient editor helpers (`npm test`).
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { State } from "../../api/types.ts";
import type { RGB } from "./color.ts";
import {
  addStop,
  canAddStop,
  canRemoveStop,
  gradientCapable,
  gradientCss,
  gradientModes,
  gradientOf,
  gradientServiceData,
  initialStops,
  moveStop,
  multicolorEffects,
  removeStop,
  setStop,
} from "./gradient.ts";

const S = (attributes: Record<string, unknown>): State => ({ entity_id: "light.strip", state: "on", attributes }) as unknown as State;
const R: RGB = [255, 0, 0];
const G: RGB = [0, 255, 0];
const B: RGB = [0, 0, 255];

describe("gradient attributes", () => {
  it("reads capability, current gradient and modes", () => {
    assert.equal(gradientCapable(S({ gradient_points_capable: 5 })), 5);
    assert.equal(gradientCapable(S({ gradient_points_capable: 1 })), 0);
    assert.equal(gradientCapable(S({})), 0);
    assert.deepEqual(gradientOf(S({ gradient: [[255, 0, 0], [0, 0, 300], "x", [1, 2]] })), [R, B]);
    assert.deepEqual(gradientModes(S({ gradient_modes: ["interpolated_palette", 3] })), ["interpolated_palette"]);
    assert.deepEqual(multicolorEffects(S({ multicolor_effects: ["Ocean", "Party"] })), ["Ocean", "Party"]);
    assert.deepEqual(multicolorEffects(undefined), []);
  });
  it("starts from the light's gradient, its colour, or a default pair, within the limit", () => {
    assert.deepEqual(initialStops(S({ gradient_points_capable: 2, gradient: [R, G, B] })), [R, G]);
    assert.equal(initialStops(S({ gradient_points_capable: 5, rgb_color: G }))[0], G);
    assert.equal(initialStops(S({ gradient_points_capable: 5 })).length, 2);
  });
});

describe("stop editing", () => {
  it("adds up to the light's limit, with the neighbours' midpoint", () => {
    const two = [R, B];
    assert.deepEqual(addStop(two, 5, 0), [R, [128, 0, 128], B]);
    assert.deepEqual(addStop(two, 5), [R, B, [128, 0, 128]]);
    assert.equal(canAddStop(two, 2), false);
    assert.equal(addStop(two, 2), two);
  });
  it("never removes below two stops", () => {
    assert.deepEqual(removeStop([R, G, B], 1), [R, B]);
    assert.equal(canRemoveStop([R, B]), false);
    assert.deepEqual(removeStop([R, B], 0), [R, B]);
    assert.deepEqual(removeStop([R, G, B], 7), [R, G, B]);
  });
  it("reorders within the ends", () => {
    assert.deepEqual(moveStop([R, G, B], 0, 1), [G, R, B]);
    assert.deepEqual(moveStop([R, G, B], 2, -1), [R, B, G]);
    assert.deepEqual(moveStop([R, G, B], 0, -1), [R, G, B]);
    assert.deepEqual(moveStop([R, G, B], 2, 1), [R, G, B]);
    assert.deepEqual(setStop([R, G], 1, B), [R, B]);
  });
});

describe("preview and service data", () => {
  it("draws strip order left to right, mirrored and scattered", () => {
    assert.equal(gradientCss([R, B]), "linear-gradient(to right, rgb(255 0 0), rgb(0 0 255))");
    assert.equal(gradientCss([R, B], "interpolated_palette_mirrored"), "linear-gradient(to right, rgb(0 0 255), rgb(255 0 0), rgb(0 0 255))");
    assert.match(gradientCss([R, B], "random_pixelated"), /rgb\(255 0 0\) 0\.00% 50\.00%, rgb\(0 0 255\) 50\.00% 100\.00%/);
  });
  it("builds hue.set_gradient data", () => {
    assert.deepEqual(gradientServiceData("light.strip", [R, B], "interpolated_palette"), { entity_id: "light.strip", colors: [R, B], mode: "interpolated_palette" });
    assert.deepEqual(gradientServiceData("light.strip", [R, B], ""), { entity_id: "light.strip", colors: [R, B] });
  });
});
