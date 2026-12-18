import { type ReactNode, createContext, useCallback, useContext, useState } from "react";

import type { Loaded } from "./useLoad";

/** The line under the navigation that says what was last done, or why it failed. */
export type Said = { kind: "ok" | "error"; text: string } | null;

const StatusContext = createContext<(said: Said) => void>(() => {});

export function useStatus(): (said: Said) => void {
  return useContext(StatusContext);
}

export function StatusProvider({ children }: { children: (said: Said) => ReactNode }) {
  const [said, setSaid] = useState<Said>(null);
  return <StatusContext.Provider value={setSaid}>{children(said)}</StatusContext.Provider>;
}

/** Why something failed, as one line. */
export function reason(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Runs `action`, saying `done` when it succeeds or why it failed; returns whether it succeeded. */
export function useAct(): (action: () => Promise<unknown>, done: string) => Promise<boolean> {
  const say = useStatus();
  return useCallback(
    async (action, done) => {
      say(null);
      try {
        await action();
        say({ kind: "ok", text: done });
        return true;
      } catch (error) {
        say({ kind: "error", text: reason(error) });
        return false;
      }
    },
    [say],
  );
}

/** What a load shows while it runs or after it failed; `null` once it has loaded. */
export function Pending<T>({ loaded }: { loaded: Loaded<T> }) {
  if (loaded.state === "loading") return <p className="muted">Loading…</p>;
  if (loaded.state === "failed") return <p className="status error">{loaded.error.message}</p>;
  return null;
}

export function Badge({ kind, children }: { kind?: "ok" | "warn" | "main"; children: ReactNode }) {
  return <span className={kind ? `badge ${kind}` : "badge"}>{children}</span>;
}

/** A command to run, with a button that copies it. */
export function Command({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    void navigator.clipboard?.writeText(text).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });
  };
  return (
    <div className="command">
      <code>{text}</code>
      {navigator.clipboard && (
        <button type="button" onClick={copy}>
          {copied ? "Copied" : "Copy"}
        </button>
      )}
    </div>
  );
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

export function mib(n: number): string {
  return n % 1024 === 0 ? `${n / 1024} GiB` : `${n} MiB`;
}

export function when(at: string): string {
  return new Date(at).toISOString().slice(0, 16).replace("T", " ") + " UTC";
}

/** An image id, short: its digest's first twelve characters. */
export function shortImage(id: string): string {
  return id.replace(/^sha256:/, "").slice(0, 12);
}
