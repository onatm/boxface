import { createContext, useContext } from "react";
import { NavLink, Outlet } from "react-router";

import { ApiError, api, type CallerView } from "./api";
import { useLoad } from "./useLoad";

const CallerContext = createContext<CallerView | null>(null);

/** The caller the server recognised; inside the layout, once it has loaded. */
export function useCaller(): CallerView {
  const caller = useContext(CallerContext);
  if (!caller) throw new Error("useCaller outside the layout");
  return caller;
}

export function Layout() {
  const [caller] = useLoad(api.caller);
  return (
    <main>
      <nav>
        <NavLink to="/secrets">Secrets</NavLink>
        <NavLink to="/access">Access</NavLink>
        {caller.state === "loaded" && <span className="who">{caller.value.owner}</span>}
      </nav>
      {caller.state === "loading" && <p className="empty">Loading…</p>}
      {caller.state === "failed" && <Refused error={caller.error} />}
      {caller.state === "loaded" && (
        <CallerContext.Provider value={caller.value}>
          <Outlet />
        </CallerContext.Provider>
      )}
    </main>
  );
}

function Refused({ error }: { error: Error }) {
  if (error instanceof ApiError && error.status === 401) {
    return (
      <p className="error" role="alert">
        This server doesn't recognise you: reach it through <code>tailscale serve</code> signed in as
        its owner, or through a tunnel to its socket.
      </p>
    );
  }
  return (
    <p className="error" role="alert">
      {error.message}
    </p>
  );
}
