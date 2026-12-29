import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";

import { ApiError, type CallerView, type ImageView, type Via } from "./api";
import type { Loaded } from "./useLoad";

/** What was last said about one thing on a page: done, or why it failed and what to do next. */
export type Said = { kind: "ok" | "error"; text: string } | null;

/** What to do next after a refusal, by its code: the API's message says what, this says how on. */
const NEXT: Record<string, string> = {
  capacity_exceeded: "Delete an environment, or make this one smaller. If it is the host's memory that is short, stopping one is enough.",
  profile_not_ready: "Wait for its build to end on the profile's page, or fix it if it failed.",
  name_taken: "Pick another name.",
  environment_not_running: "Start it first.",
  environment_deleted: "It is deleted: make a new one.",
  image_in_use: "Point the alias elsewhere, or delete the environments that use it, first.",
  profile_in_use: "Take it out of your defaults first.",
  secret_exists: "Replace its value in the list instead.",
  worker_unavailable: "The worker isn't answering: check boxface-worker on the host.",
  guest_failed: "Its guest agent didn't answer: stop it and start it again.",
};

/** Why something failed, as a sentence, and what to do next when the API's code says. */
export function explain(error: unknown): string {
  if (error instanceof ApiError) {
    const next = NEXT[error.code];
    return next ? `${error.message.replace(/\.?$/, ".")} ${next}` : error.message;
  }
  return error instanceof Error ? error.message : String(error);
}

/**
 * Runs actions for one thing on a page, keeping what was said about the last one to show beside
 * it. `run` returns whether the action succeeded.
 */
export function useAction(): {
  run: (action: () => Promise<unknown>, done?: string) => Promise<boolean>;
  said: Said;
  busy: boolean;
  clear: () => void;
  fail: (text: string) => void;
} {
  const [said, setSaid] = useState<Said>(null);
  const [busy, setBusy] = useState(false);
  const run = useCallback(async (action: () => Promise<unknown>, done?: string) => {
    setSaid(null);
    setBusy(true);
    try {
      await action();
      if (done) setSaid({ kind: "ok", text: done });
      return true;
    } catch (error) {
      setSaid({ kind: "error", text: explain(error) });
      return false;
    } finally {
      setBusy(false);
    }
  }, []);
  const clear = useCallback(() => setSaid(null), []);
  const fail = useCallback((text: string) => setSaid({ kind: "error", text }), []);
  return { run, said, busy, clear, fail };
}

/** What was said, where it is shown; nothing until something is. */
export function Say({ said }: { said: Said }) {
  if (!said) return null;
  return (
    <p className={`said ${said.kind}`} role={said.kind === "error" ? "alert" : "status"}>
      {said.text}
    </p>
  );
}

/** What a load shows while it runs or after it failed; `null` once it has loaded. */
export function Pending<T>({ loaded }: { loaded: Loaded<T> }) {
  if (loaded.state === "loading") return <p className="muted">Loading…</p>;
  if (loaded.state === "failed") return <p className="said error">{explain(loaded.error)}</p>;
  return null;
}

export type Tone = "ok" | "moving" | "idle" | "bad";

/** A state's box: the logo's shape, always beside the state in words. */
export function Box({ tone, large }: { tone: Tone; large?: boolean }) {
  return <span className={large ? `box large ${tone}` : `box ${tone}`} aria-hidden="true" />;
}

/** A dialog over the page, open while it is rendered; Escape closes it. */
export function Dialog({ label, close, children }: { label: string; close: () => void; children: ReactNode }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const element = dialog.current;
    element?.showModal();
    return () => element?.close();
  }, []);
  return (
    <dialog
      ref={dialog}
      className="dialog"
      aria-label={label}
      onCancel={(event) => {
        event.preventDefault();
        close();
      }}
    >
      {children}
    </dialog>
  );
}

/** One choice of a few, shown side by side. */
export function Segments<T extends string>({
  label,
  options,
  value,
  choose,
}: {
  label: string;
  options: readonly T[];
  value: T;
  choose: (value: T) => void;
}) {
  return (
    <div className="segments" role="group" aria-label={label}>
      {options.map((option) => (
        <button key={option} type="button" aria-pressed={option === value} onClick={() => choose(option)}>
          {option}
        </button>
      ))}
    </div>
  );
}

/** A command to run, with a button that copies it. */
export function Command({ text, primary = false }: { text: string; primary?: boolean }) {
  return (
    <div className="command">
      <code>{text}</code>
      <CopyCommand text={text} primary={primary} />
    </div>
  );
}

export function CopyCommand({ text, primary = false, disabled }: { text: string; primary?: boolean; disabled?: boolean }) {
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      window.prompt("Copy this command", text);
    }
  };
  return (
    <button type="button" className={primary ? "primary" : undefined} disabled={disabled} aria-label={`Copy ${text}`} onClick={() => void copy()}>
      <span aria-live="polite">{copied ? "Copied" : "Copy"}</span>
    </button>
  );
}

/** A part of a command: as it is, or for the reader to type, quoted for the shell unless it is a command itself. */
export type Part = string | { field: string; hint: string; raw?: boolean };

const quoted = (value: string) => (/^[\w@%+=:,./~-]+$/.test(value) ? value : `'${value.replaceAll("'", `'\\''`)}'`);

/** Text broken at its spaces alone, not within `--forward`. */
function Words({ text }: { text: string }) {
  return text.split(/( +)/).map((word, i) => (i % 2 ? word : word && <span key={i}>{word}</span>));
}

/** A row of a sheet: what a command does, the whole command, and its own Copy, once its fields are typed. */
export function CommandRow({
  what,
  parts,
  step,
  note,
  primary = false,
}: {
  what: ReactNode;
  parts: Part[];
  step?: number;
  note?: ReactNode;
  primary?: boolean;
}) {
  const [typed, setTyped] = useState<Record<string, string>>({});
  const valueOf = (part: Exclude<Part, string>) => (typed[part.field] ?? "").trim();
  const ready = parts.every((part) => typeof part === "string" || valueOf(part) !== "");
  const text = parts
    .map((part) => (typeof part === "string" ? part : part.raw ? valueOf(part) : quoted(valueOf(part))))
    .join("");
  return (
    <div className="line runs">
      {step !== undefined && (
        <span className="step-n" aria-hidden="true">
          {step}
        </span>
      )}
      <div className="grow col tight">
        <p>{what}</p>
        <code className="whole">
          {parts.map((part, i) =>
            typeof part === "string" ? (
              <Words key={i} text={part} />
            ) : (
              <input
                key={i}
                aria-label={part.field}
                placeholder={part.hint}
                value={typed[part.field] ?? ""}
                style={{ width: `${Math.max(part.hint.length, (typed[part.field] ?? "").length) + 3}ch` }}
                autoCapitalize="off"
                autoComplete="off"
                spellCheck={false}
                onChange={(event) => setTyped({ ...typed, [part.field]: event.target.value })}
              />
            ),
          )}
        </code>
        {note && <p className="small muted">{note}</p>}
      </div>
      <CopyCommand text={text} primary={primary} disabled={!ready} />
    </div>
  );
}

/** What a page does, from a terminal: a row for each command. */
export function FromTerminal({ commands }: { commands: { what: ReactNode; parts: Part[] }[] }) {
  return (
    <section className="col">
      <h2>The same from a terminal</h2>
      <div className="sheet">
        {commands.map((command, i) => (
          <CommandRow key={i} {...command} />
        ))}
      </div>
    </section>
  );
}

export function isAdmin(caller: CallerView): boolean {
  return caller.authority === "admin";
}

/** How the caller came, in a few words. */
export function came(via: Via): string {
  return via.kind === "host" ? "from this host" : `over ${via.network}`;
}

export function bytes(n: number): string {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = n;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

/** GiB, with at most two places: what sizes and limits are said in. */
export function gib(mib: number): number {
  return Math.round((mib / 1024) * 100) / 100;
}

export function mib(n: number): string {
  return n % 1024 === 0 ? `${n / 1024} GiB` : `${n} MiB`;
}

/** Whether there is room for the rail beside a page; without it, the rail is a screen of its own. */
export function useWide(): boolean {
  const [query] = useState(() => window.matchMedia("(min-width: 44.01rem)"));
  const [wide, setWide] = useState(query.matches);
  useEffect(() => {
    const change = () => setWide(query.matches);
    query.addEventListener("change", change);
    return () => query.removeEventListener("change", change);
  }, [query]);
  return wide;
}

const TIME = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const DATE = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });
const YEAR = new Intl.DateTimeFormat(undefined, { year: "numeric", month: "short", day: "numeric" });

/** A time as people say it: today 09:12, yesterday 18:40, Dec 14, or with its year if not this one. */
export function day(at: string): string {
  const then = new Date(at);
  const now = new Date();
  const midnight = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  if (then.getTime() >= midnight) return `today ${TIME.format(then)}`;
  if (then.getTime() >= midnight - 86_400_000) return `yesterday ${TIME.format(then)}`;
  return then.getFullYear() === now.getFullYear() ? DATE.format(then) : YEAR.format(then);
}

/** How long ago, roughly: 40 s, 3 min, 2 h, 5 days. */
export function ago(at: string): string {
  const seconds = Math.max(0, Math.round((Date.now() - new Date(at).getTime()) / 1000));
  if (seconds < 60) return `${seconds} s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3600)} h`;
  return `${Math.floor(seconds / 86_400)} days`;
}

/** An image id, short: its digest's first twelve characters. */
export function shortImage(id: string): string {
  return id.replace(/^sha256:/, "").slice(0, 12);
}

/** An image by what people call it: its aliases, else its short digest. */
export function imageName(id: string, images: ImageView[]): string {
  const image = images.find((i) => i.id === id);
  return image && image.aliases.length > 0 ? image.aliases.join(", ") : shortImage(id);
}

/** An image by its name, if it has one, and when it was imported. */
export function imageLine(id: string, images: ImageView[]): string {
  const image = images.find((i) => i.id === id);
  if (!image) return shortImage(id);
  const name = imageName(id, images);
  return name === shortImage(id) ? `Imported ${day(image.created_at)}` : `${name}, imported ${day(image.created_at)}`;
}
