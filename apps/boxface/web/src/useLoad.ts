import { useCallback, useEffect, useState } from "react";

/** What a load gave: nothing yet, its value, or why it failed. */
export type Loaded<T> =
  | { state: "loading" }
  | { state: "loaded"; value: T }
  | { state: "failed"; error: Error };

/** Loads `load` once, and again on `reload`. */
export function useLoad<T>(load: () => Promise<T>): [Loaded<T>, () => void] {
  const [loaded, setLoaded] = useState<Loaded<T>>({ state: "loading" });
  const [round, setRound] = useState(0);
  useEffect(() => {
    let current = true;
    load().then(
      (value) => current && setLoaded({ state: "loaded", value }),
      (error: unknown) =>
        current &&
        setLoaded({ state: "failed", error: error instanceof Error ? error : new Error(String(error)) }),
    );
    return () => {
      current = false;
    };
    // `load` is one of `api`'s, the same on every render; `reload` loads again.
  }, [round]);
  const reload = useCallback(() => setRound((n) => n + 1), []);
  return [loaded, reload];
}
