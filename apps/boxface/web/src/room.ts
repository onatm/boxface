// How many more environments fit by the host's limits, and whether the host has the memory to start one.

import type { LimitsView, TemplateView, UsageView } from "./api";
import { defaults } from "./describe";
import { gib } from "./ui";

export interface Size {
  vcpus: number;
  memory_mib: number;
  disk_gib: number;
}

/** One limit that is set: what is left of it, and how many environments of a size fit in that. */
export interface Left {
  key: keyof LimitsView;
  name: string;
  limit: number;
  left: number;
  /** `null` when there is no size to count by. */
  fits: number | null;
}

export interface Room {
  lefts: Left[];
  /** How many more fit, by the limit that runs out first; `null` if no limit says. */
  count: number | null;
  /** The limit that runs out first. */
  first: Left | null;
  /** Whether nothing more fits, whatever its size. */
  none: boolean;
}

const NAMES: { key: keyof LimitsView; name: string }[] = [
  { key: "environments", name: "Environments" },
  { key: "vcpus", name: "vCPUs" },
  { key: "memory_mib", name: "Memory" },
  { key: "disk_gib", name: "Disk" },
];

/** The room left at `size`, with `usage` in use across every owner. */
export function roomFor(limits: LimitsView, usage: UsageView, size: Size | null): Room {
  const each = { environments: 1, vcpus: size?.vcpus, memory_mib: size?.memory_mib, disk_gib: size?.disk_gib };
  const lefts = NAMES.flatMap(({ key, name }): Left[] => {
    const limit = limits[key];
    if (limit === undefined) return [];
    const left = Math.max(0, limit - usage[key]);
    const one = each[key];
    return [{ key, name, limit, left, fits: one ? Math.floor(left / one) : null }];
  });
  let first: Left | null = null;
  for (const left of lefts) {
    if (left.fits !== null && (first === null || left.fits < (first.fits ?? 0))) first = left;
  }
  return { lefts, count: first?.fits ?? null, first, none: lefts.some((left) => left.left === 0) };
}

/** The size new environments get, if the defaults say all of it. */
export function defaultSize(templates: TemplateView[]): Size | null {
  const saved = defaults(templates);
  if (saved?.vcpus === undefined || saved.memory_mib === undefined || saved.disk_gib === undefined) return null;
  return { vcpus: saved.vcpus, memory_mib: saved.memory_mib, disk_gib: saved.disk_gib };
}

/** Whether the host is short of the memory to start one of `size` now; `false` if it can't say. */
export function shortOfMemory(usage: UsageView, size: Size | null): boolean {
  return size !== null && usage.largest_start_mib !== undefined && usage.largest_start_mib < size.memory_mib;
}

/** An amount of a limit, in the unit it is said in. */
export function amount(key: keyof LimitsView, n: number): string {
  if (key === "memory_mib") return `${gib(n)} GiB`;
  return key === "disk_gib" ? `${n} GiB` : String(n);
}

/** A size in words: 1 vCPU, 2 GiB memory, 15 GiB disk. */
export function sizeWords(size: Size): string {
  return `${size.vcpus} vCPU, ${gib(size.memory_mib)} GiB memory, ${size.disk_gib} GiB disk`;
}
