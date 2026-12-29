import { createContext, useContext, useEffect, useRef } from "react";
import { Link, Outlet, useLocation } from "react-router";

import { ApiError, type CallerView, api } from "./api";
import { Create } from "./Create";
import { HomeProvider, useHome } from "./home";
import { OperationsProvider } from "./operations";
import { needsSetup } from "./pages/FirstRun";
import { Brand, Rail, RoomDialog } from "./Rail";
import { useWide } from "./ui";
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
  if (caller.state !== "loaded") {
    return (
      <main>
        <div className="page">
          <Brand />
          {caller.state === "loading" ? <p className="muted">Loading…</p> : <Refused error={caller.error} />}
        </div>
      </main>
    );
  }
  return (
    <CallerContext.Provider value={caller.value}>
      <OperationsProvider>
        <HomeProvider>
          <Shell caller={caller.value} />
        </HomeProvider>
      </OperationsProvider>
    </CallerContext.Provider>
  );
}

/** The rail beside the page; on a phone, the rail is the first screen and each page is its own. */
function Shell({ caller }: { caller: CallerView }) {
  const { home, asking, ask } = useHome();
  const { pathname } = useLocation();
  const wide = useWide();
  const main = useRef<HTMLElement>(null);
  const shown = useRef(pathname);
  useEffect(() => {
    if (shown.current === pathname) return;
    shown.current = pathname;
    window.scrollTo(0, 0);
    main.current?.focus({ preventScroll: true });
  }, [pathname]);

  const first = pathname === "/";
  return (
    <div className="shell">
      <header className="top">
        {first ? <Brand /> : <Link to="/">Environments</Link>}
        <span className="small muted">{caller.owner}</span>
      </header>
      {wide && <Rail caller={caller} />}
      {(wide || !first || needsSetup(home) || home.environments.length === 0) && (
        <main ref={main} tabIndex={-1}>
          <div className="page">
            <Outlet />
          </div>
        </main>
      )}
      {!wide && first && <Rail caller={caller} />}
      {asking === "create" && <Create close={() => ask(null)} />}
      {asking === "room" && <RoomDialog />}
    </div>
  );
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
