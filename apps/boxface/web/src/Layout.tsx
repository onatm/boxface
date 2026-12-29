import { createContext, useContext } from "react";
import { NavLink, Outlet } from "react-router";

import { ApiError, api, type CallerView, type Via } from "./api";
import { OperationsProvider } from "./operations";
import { useLoad } from "./useLoad";

const CallerContext = createContext<CallerView | null>(null);

/** The caller the server recognised; inside the layout, once it has loaded. */
export function useCaller(): CallerView {
  const caller = useContext(CallerContext);
  if (!caller) throw new Error("useCaller outside the layout");
  return caller;
}

export function isAdmin(caller: CallerView): boolean {
  return caller.authority === "admin";
}

/** The places, in order: what you use every day, then the host, which is the admin's alone. */
const PLACES: { to: string; name: string; admin?: boolean }[] = [
  { to: "/", name: "Environments" },
  { to: "/profiles", name: "Profiles" },
  { to: "/secrets", name: "Secrets" },
  { to: "/host", name: "Host", admin: true },
];

/** How the caller came, in a few words. */
export function came(via: Via): string {
  return via.kind === "host" ? "from this host" : `over ${via.network}`;
}

export function Layout() {
  const [caller] = useLoad(api.caller);
  return (
    <div className="shell">
      <header className="top">
        <div className="brand">
          <svg width="22" height="22" viewBox="0 0 32 32" aria-hidden="true">
            <rect x="3" y="3" width="26" height="26" rx="6" fill="currentColor" />
            <rect x="10" y="10" width="12" height="12" rx="2" className="brand-hole" />
          </svg>
          Boxface
        </div>
        {caller.state === "loaded" && (
          <>
            <nav aria-label="Places">
              {PLACES.filter((place) => !place.admin || isAdmin(caller.value)).map((place) => (
                <NavLink
                  key={place.to}
                  to={place.to}
                  end={place.to === "/"}
                  className={({ isActive }) => (isActive || isEnvironment(place.to) ? "active" : undefined)}
                >
                  {place.name}
                </NavLink>
              ))}
            </nav>
            <div className="who">
              <strong>{caller.value.owner}</strong>
              <span>
                {isAdmin(caller.value) ? "Admin" : "Owner"} · {came(caller.value.via)}
              </span>
            </div>
          </>
        )}
      </header>
      <main>
        {caller.state === "loading" && <p className="muted">Loading…</p>}
        {caller.state === "failed" && <Refused error={caller.error} />}
        {caller.state === "loaded" && (
          <CallerContext.Provider value={caller.value}>
            <OperationsProvider>
              <Outlet />
            </OperationsProvider>
          </CallerContext.Provider>
        )}
      </main>
    </div>
  );
}

/** An environment's own page lights up Environments too. */
function isEnvironment(to: string): boolean {
  return to === "/" && window.location.pathname.startsWith("/environments/");
}

function Refused({ error }: { error: Error }) {
  if (error instanceof ApiError && error.status === 401) {
    return (
      <p className="said error" role="alert">
        This server doesn't recognise you: reach it through <code>tailscale serve</code> signed in as its owner, or
        through a tunnel to its socket.
      </p>
    );
  }
  return (
    <p className="said error" role="alert">
      {error.message}
    </p>
  );
}
