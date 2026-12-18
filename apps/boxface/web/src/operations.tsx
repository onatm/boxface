import { type ReactNode, createContext, useCallback, useContext, useState } from "react";

import { type OperationView, type Step, follow } from "./api";
import { STEPS, stepsOf } from "./describe";
import { explain } from "./ui";

/** An operation this tab follows: the steps it plans, the ones done, and how it ended. */
export interface Followed {
  operation: OperationView;
  planned: Step[];
  done: Step[];
  ended: "running" | "succeeded" | "failed";
  /** Why it failed, and at which step, as a sentence. */
  failure?: string;
}

interface Operations {
  /** The operation followed for an environment, if any: running, or how the last one ended. */
  of: (environment: string) => Followed | undefined;
  /** Starts an operation and follows it; resolves once it ends, with whether it succeeded. */
  start: (begin: () => Promise<OperationView>, ended?: () => void) => Promise<{ ok: boolean; error?: string }>;
  /** Forgets how an environment's last operation ended. */
  dismiss: (environment: string) => void;
}

const OperationsContext = createContext<Operations | null>(null);

export function useOperations(): Operations {
  const operations = useContext(OperationsContext);
  if (!operations) throw new Error("useOperations outside its provider");
  return operations;
}

/**
 * Follows the operations started in this tab, by environment, so that any page showing an
 * environment shows its progress: they go on as the pages change.
 */
export function OperationsProvider({ children }: { children: ReactNode }) {
  const [followed, setFollowed] = useState<Map<string, Followed>>(new Map());

  const put = useCallback((environment: string, change: (f: Followed | undefined) => Followed | undefined) => {
    setFollowed((map) => {
      const next = new Map(map);
      const value = change(next.get(environment));
      if (value) next.set(environment, value);
      else next.delete(environment);
      return next;
    });
  }, []);

  const start = useCallback<Operations["start"]>(
    async (begin, ended) => {
      let operation: OperationView;
      try {
        operation = await begin();
      } catch (error) {
        return { ok: false, error: explain(error) };
      }
      const environment = operation.environment;
      put(environment, () => ({ operation, planned: stepsOf(operation), done: [], ended: "running" }));
      ended?.();
      let last: OperationView;
      try {
        last = await follow(operation, (step) =>
          put(environment, (f) => f && { ...f, done: [...f.done, step.step] }),
        );
      } catch (error) {
        const failure = explain(error);
        put(environment, (f) => f && { ...f, ended: "failed", failure });
        ended?.();
        return { ok: false, error: failure };
      }
      if (last.state === "failed") {
        const error = last.error;
        const failure =
          error.failure === "step" ? `${STEPS[error.step]} failed: ${error.message}` : `It failed: ${error.message}`;
        put(environment, (f) => f && { ...f, operation: last, ended: "failed", failure });
        ended?.();
        return { ok: false, error: failure };
      }
      put(environment, () => undefined);
      ended?.();
      return { ok: true };
    },
    [put],
  );

  const of = useCallback((environment: string) => followed.get(environment), [followed]);
  const dismiss = useCallback((environment: string) => put(environment, () => undefined), [put]);

  return <OperationsContext.Provider value={{ of, start, dismiss }}>{children}</OperationsContext.Provider>;
}

/** An operation's progress: a bar per step, and what it does now, or why it failed. */
export function Progress({ followed }: { followed: Followed }) {
  const { planned, done, ended, failure } = followed;
  const now = planned[done.length];
  return (
    <div className="progress" aria-live="polite">
      <div className="bars" aria-hidden="true">
        {planned.map((step, i) => (
          <span
            key={step}
            className={i < done.length ? "bar done" : i === done.length && ended === "running" ? "bar now" : "bar"}
          />
        ))}
      </div>
      {ended === "running" && (
        <span className="muted">
          Step {Math.min(done.length + 1, planned.length)} of {planned.length}
          {now ? `: ${STEPS[now]}…` : ""}
        </span>
      )}
      {ended === "failed" && <span className="said error">{failure}</span>}
    </div>
  );
}
