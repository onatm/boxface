import { type ReactNode, createContext, useContext, useEffect, useRef, useState } from "react";
import { useLocation } from "react-router";

import { api } from "./api";
import { MOVING } from "./describe";
import { useOperations } from "./operations";
import { Pending } from "./ui";
import { useLoad } from "./useLoad";

/** What the rail and the environments' pages read: each profile's history too, to name the revision behind a drive. */
async function loadHome() {
  const [environments, images, templates, profiles, capabilities, usage] = await Promise.all([
    api.environments(),
    api.images(),
    api.templates(),
    api.profiles(),
    api.capabilities(),
    api.usage(),
  ]);
  const histories = await Promise.all(profiles.map((profile) => api.profile(profile.name)));
  return { environments, images, templates, histories, capabilities, usage };
}

export type Home = Awaited<ReturnType<typeof loadHome>>;

/** The dialogs any page may open: a new environment, and why there is the room there is. */
export type Asking = "create" | "room" | null;

interface HomeValue {
  home: Home;
  reload: () => void;
  /** Why the last reload failed, when what is shown is older than that. */
  stale: Error | null;
  asking: Asking;
  ask: (asking: Asking) => void;
}

const HomeContext = createContext<HomeValue | null>(null);

export function useHome(): HomeValue {
  const home = useContext(HomeContext);
  if (!home) throw new Error("useHome outside its provider");
  return home;
}

/** Loads the home once for every page, and again as the page changes, while something moves, and now and then. */
export function HomeProvider({ children }: { children: ReactNode }) {
  const [loaded, reload] = useLoad(loadHome);
  const operations = useOperations();
  const [asking, ask] = useState<Asking>(null);
  const last = useRef<Home | null>(null);
  if (loaded.state === "loaded") last.current = loaded.value;
  const home = last.current;

  const { pathname } = useLocation();
  const shown = useRef(pathname);
  useEffect(() => {
    if (shown.current === pathname) return;
    shown.current = pathname;
    reload();
  }, [pathname, reload]);

  const moving = home?.environments.some(
    (e) => MOVING.has(e.observed.state) || operations.of(e.id)?.ended === "running",
  );
  useEffect(() => {
    const timer = setInterval(reload, moving ? 2000 : 15_000);
    return () => clearInterval(timer);
  }, [moving, reload]);

  if (!home) {
    return (
      <main>
        <Pending loaded={loaded} />
      </main>
    );
  }
  const stale = loaded.state === "failed" ? loaded.error : null;
  return <HomeContext.Provider value={{ home, reload, stale, asking, ask }}>{children}</HomeContext.Provider>;
}
