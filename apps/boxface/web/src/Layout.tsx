import { createContext, useContext, useEffect } from "react";
import { NavLink, Outlet, useLocation } from "react-router";

import { ApiError, api, type CallerView } from "./api";
import { StatusProvider, useStatus } from "./ui";
import { useLoad } from "./useLoad";

const CallerContext = createContext<CallerView | null>(null);

/** The caller the server recognised; inside the layout, once it has loaded. */
export function useCaller(): CallerView {
  const caller = useContext(CallerContext);
  if (!caller) throw new Error("useCaller outside the layout");
  return caller;
}

/** The navigation's groups, in order. A page an admin alone may use is left out for others. */
const GROUPS: { label?: string; pages: { to: string; name: string; admin?: boolean }[] }[] = [
  { pages: [{ to: "/", name: "Overview" }] },
  {
    label: "Environments",
    pages: [
      { to: "/environments", name: "Environments" },
      { to: "/template", name: "Template" },
      { to: "/secrets", name: "Secrets" },
    ],
  },
  {
    label: "Baseline",
    pages: [
      { to: "/images", name: "Images" },
      { to: "/profiles", name: "Profiles" },
    ],
  },
  { label: "Access", pages: [{ to: "/access", name: "Access" }] },
  { pages: [{ to: "/host", name: "Host" }] },
];

export function Layout() {
  const [caller] = useLoad(api.caller);
  const admin = caller.state === "loaded" && caller.value.authority === "admin";
  return (
    <StatusProvider>
      {(said) => (
        <>
          <ClearOnNavigate />
          <header className="top">
            <span className="brand">Boxface</span>
            {caller.state === "loaded" && <span className="who">{caller.value.owner}</span>}
          </header>
          {caller.state === "loaded" && (
            <nav className="nav" aria-label="Sections">
              {GROUPS.map((group, i) => {
                const links = group.pages
                  .filter((page) => admin || !page.admin)
                  .map((page) => (
                    <NavLink key={page.to} to={page.to} end={page.to === "/"}>
                      {page.name}
                    </NavLink>
                  ));
                if (!group.label) return <div key={i} className="nav-plain">{links}</div>;
                return (
                  <div key={i} className="nav-group" role="group" aria-label={group.label}>
                    <span className="nav-label" aria-hidden="true">
                      {group.label}
                    </span>
                    {links}
                  </div>
                );
              })}
            </nav>
          )}
          <main>
            <p className={said ? `status ${said.kind}` : "status"} role="status" aria-live="polite">
              {said?.text}
            </p>
            {caller.state === "loading" && <p className="muted">Loading…</p>}
            {caller.state === "failed" && <Refused error={caller.error} />}
            {caller.state === "loaded" && (
              <CallerContext.Provider value={caller.value}>
                <Outlet />
              </CallerContext.Provider>
            )}
          </main>
        </>
      )}
    </StatusProvider>
  );
}

function Refused({ error }: { error: Error }) {
  if (error instanceof ApiError && error.status === 401) {
    return (
      <p className="status error" role="alert">
        This server doesn't recognise you: reach it through <code>tailscale serve</code> signed in as its
        owner, or through a tunnel to its socket.
      </p>
    );
  }
  return (
    <p className="status error" role="alert">
      {error.message}
    </p>
  );
}

/** What was said about one page is cleared on going to another. */
function ClearOnNavigate() {
  const say = useStatus();
  const { pathname } = useLocation();
  useEffect(() => say(null), [pathname, say]);
  return null;
}
