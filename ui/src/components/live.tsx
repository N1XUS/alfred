// Live-data helpers for component bodies: hub event subscriptions, polling and clock ticks. Each one owns a
// `clientEffect`, so it starts when the component mounts and stops (unsubscribes / clears its timer) when it goes.
import { signal, type Signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { connection, subscribeEvents } from "../api/ws.ts";

/**
 * Call `fn` for each hub event of `type` (one or several) while the websocket is connected (re-subscribed on every
 * reconnect). `refresh`: also call `fn()` right when (re)connected, to catch up on what was missed. `when`: only
 * while it holds (checked first; a reactive condition).
 */
export function onHubEvent(type: string | readonly string[], fn: (event?: unknown) => void, opts: { refresh?: boolean; when?: () => boolean } = {}): void {
  clientEffect(() => {
    if ((opts.when && !opts.when()) || connection() !== "connected") return;
    if (opts.refresh) fn();
    const offs = (typeof type === "string" ? [type] : type).map((t) => subscribeEvents(t, fn));
    return () => offs.forEach((off) => off());
  });
}

/**
 * Call `fn` every `ms` (a number or a reactive getter: the timer restarts when it changes). `immediate`: also call it
 * at once. `when`: only while it holds (a reactive condition).
 */
export function poll(ms: number | (() => number), fn: () => void, opts: { immediate?: boolean; when?: () => boolean } = {}): void {
  clientEffect(() => {
    if (opts.when && !opts.when()) return;
    const every = typeof ms === "number" ? ms : ms();
    if (opts.immediate) fn();
    const id = setInterval(fn, every);
    return () => clearInterval(id);
  });
}

/**
 * A clock (`Date.now()`) that ticks every `ms` while `when` holds (always when omitted); 0 until it first ticks.
 * For countdowns and progress bars; relative "x min ago" texts use the shared `now` from lib/format.ts.
 */
export function ticker(ms: number, when?: () => boolean): Signal<number> {
  const clock = signal(0);
  clientEffect(() => {
    if (when && !when()) return;
    clock.set(Date.now());
    const id = setInterval(() => clock.set(Date.now()), ms);
    return () => clearInterval(id);
  });
  return clock;
}
