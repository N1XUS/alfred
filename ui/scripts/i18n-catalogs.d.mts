import type { Plugin } from "vite";
export const SOURCE: string;
export function localesIn(dir: string): string[];
export function readLocale(dir: string, locale: string): Record<string, Record<string, string>>;
export function mergedLocale(dir: string, locale: string): Record<string, string>;
export function completeness(en: Record<string, string>, cat: Record<string, string>): number;
export function alfredI18n(opts?: { dir?: string }): Plugin;
