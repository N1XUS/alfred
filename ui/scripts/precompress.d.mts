import type { Plugin } from "vite";
export const TEXT: RegExp;
export function precompress(dir: string): Promise<{ files: number; raw: number; br: number; gz: number }>;
export function alfredPrecompress(): Plugin;
