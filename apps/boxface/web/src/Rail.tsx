import { useEffect } from "react";
import { NavLink } from "react-router";

import { type CallerView, type EnvironmentView, api } from "./api";
import { MOVING, defaults, stateOf } from "./describe";
import { type Home, useHome } from "./home";
import { useOperations } from "./operations";
import { type Room, amount, defaultSize, roomFor, shortOfMemory, sizeWords } from "./room";
import { Box, Dialog, type Tone, ago, came, gib, isAdmin, useWide } from "./ui";
import { useLoad } from "./useLoad";

/** Over this many places, the words stand alone. */
const MOST_PIPS = 8;

/** The caller's environments, the room for more, and the places set up less often. */
export function Rail({ caller }: { caller: CallerView }) {
  const { home, stale, ask } = useHome();
  const { environments } = home;
  const wide = useWide();
  const size = defaultSize(home.templates);
  const room = roomFor(home.capabilities.limits, home.usage, size);
  const setUp = environments.length > 0 || defaults(home.templates) !== undefined;

  return (
    <aside className="rail" aria-label="Boxface">
      <Brand />
      {!wide && environments.length > 0 && <h1>{headline(environments)}</h1>}
      {(wide || environments.length > 0) && (
        <nav aria-label="Environments">
          <p className="heading">Environments</p>
          {environments.map((environment) => (
            <Entry key={environment.id} environment={environment} />
          ))}
          {environments.length === 0 && <p className="heading">None yet</p>}
        </nav>
      )}
      <div className="room">
        <Pips room={room} home={home} />
        {room.count !== null && (
          <div>
            <p>
              <b>{roomWords(room)}</b>
            </p>
            {size ? (
              <button className="link small" onClick={() => ask("room")}>
                {room.none ? "Make room" : room.count === 0 ? "Why?" : `Why ${room.count}?`}
              </button>
            ) : (
              <p className="small muted">The most this host allows</p>
            )}
            {room.count > 0 && shortOfMemory(home.usage, size) && (
              <p className="small warn">Not enough memory to start one now</p>
            )}
          </div>
        )}
        {setUp && !room.none && (
          <button className={wide ? undefined : "primary"} onClick={() => ask("create")}>
            New environment
          </button>
        )}
      </div>
      <nav aria-label="Setup">
        <NavLink to="/profiles">Profiles</NavLink>
        <NavLink to="/secrets">Secrets</NavLink>
        {isAdmin(caller) && <NavLink to="/host">Host</NavLink>}
      </nav>
      {stale && (
        <p className="heading bad" role="status">
          Out of date: {stale.message}
        </p>
      )}
      <p className="who">
        {caller.owner}
        {isAdmin(caller) && ", admin"}
        <br />
        {came(caller.via)}
      </p>
    </aside>
  );
}

export function Brand() {
  return (
    <div className="brand">
      <svg width="22" height="22" viewBox="0 0 32 32" aria-hidden="true">
        <rect x="3" y="3" width="26" height="26" rx="6" fill="currentColor" />
        <rect x="10" y="10" width="12" height="12" rx="2" className="brand-hole" />
      </svg>
      Boxface
    </div>
  );
}

/** Two environments by name, more by number. */
function headline(environments: EnvironmentView[]): string {
  if (environments.length <= 2) return environments.map((e) => `${e.name} ${stateOf(e).is}`).join(", ");
  const running = environments.filter((e) => e.observed.state === "running").length;
  return `${running} of ${environments.length} running`;
}

/** An environment, and what is running inside: an agent left working is why its owner comes back. */
function Entry({ environment }: { environment: EnvironmentView }) {
  const { id, name } = environment;
  const running = environment.observed.state === "running";
  const [terminals, reload] = useLoad(async () => (running ? api.terminals(id) : []));
  useEffect(() => {
    reload();
    if (!running) return;
    const timer = setInterval(reload, 15_000);
    return () => clearInterval(timer);
  }, [running, reload]);
  const operations = useOperations();
  const state = stateOf(environment);
  const open = running && terminals.state === "loaded" ? terminals.value : [];
  const [first, ...more] = open;
  const inside = first
    ? `${programOf(first.argv)}${more.length > 0 ? ` and ${more.length} more` : ""} · ${ago(first.started_at)}`
    : state.short;
  const tone: Tone = operations.of(id)?.ended === "running" && !MOVING.has(environment.observed.state) ? "moving" : state.tone;
  return (
    <NavLink className="env" to={`/environments/${encodeURIComponent(name)}`}>
      <Box tone={tone} />
      <span>
        <b className="mono">{name}</b>
        <span>{inside}</span>
      </span>
    </NavLink>
  );
}

export function programOf(argv: string[]): string {
  return argv[0]?.split("/").pop() ?? "a program";
}

function roomWords(room: Room): string {
  if (room.none) return "No places left";
  return room.count === 0 ? "No room at your default size" : `Room for ${room.count} more`;
}

/** A box for each environment, other owners' among them, and a dashed one for each that still fits. */
function Pips({ room, home }: { room: Room; home: Home }) {
  if (room.count === null || home.usage.environments + room.count > MOST_PIPS) return null;
  const others = Math.max(0, home.usage.environments - home.environments.length);
  return (
    <span className="pips" aria-hidden="true">
      {home.environments.map((environment) => (
        <Box key={environment.id} tone={stateOf(environment).tone} />
      ))}
      {Array.from({ length: others }, (_, i) => (
        <span key={`other-${i}`} className="box other" />
      ))}
      {Array.from({ length: room.count }, (_, i) => (
        <span key={`free-${i}`} className="box free" />
      ))}
    </span>
  );
}

/** Why there is room for as many as there is: each limit, what is left, and what runs out first. */
export function RoomDialog() {
  const { home, ask } = useHome();
  const size = defaultSize(home.templates);
  const room = roomFor(home.capabilities.limits, home.usage, size);
  const { lefts, first } = room;
  const others = Math.max(0, home.usage.environments - home.environments.length);
  const close = () => ask(null);
  return (
    <Dialog label="Room on this host" close={close}>
      <div className="col loose">
        <h1>{roomWords(room)}</h1>
        {size && (
          <p>
            At your default size: {sizeWords(size)}. {first && <b>{FIRST[first.key]}</b>}
          </p>
        )}
        <table>
          <thead>
            <tr>
              <th scope="col">Limit</th>
              <th scope="col" className="number">
                Left
              </th>
              <th scope="col" className="number">
                Fits
              </th>
            </tr>
          </thead>
          <tbody>
            {lefts.map((left) => (
              <tr key={left.key} className={left === first ? "first" : undefined}>
                <th scope="row">{left.name}</th>
                <td className="number">
                  {amount(left.key, left.left)} of {amount(left.key, left.limit)}
                </td>
                <td className="number">{left.fits === null ? "" : `${left.fits} more`}</td>
              </tr>
            ))}
          </tbody>
        </table>
        {size && shortOfMemory(home.usage, size) && (
          <p className="warn">
            The host is short of memory, whatever the limits allow:{" "}
            {home.usage.largest_start_mib
              ? `one of up to ${gib(home.usage.largest_start_mib)} GiB can start now`
              : "none can start now"}.
            Stopping a running environment frees its memory.
          </p>
        )}
        <p className="small muted">
          Stopped environments count, and so do disks kept from deleted ones
          {others > 0 && `. ${others} of the environments here ${others === 1 ? "is" : "are"} someone else's`}. These are
          the limits set for this host, not how busy it is.
        </p>
        {room.count === 0 && home.environments.length > 0 && (
          <div className="col tight">
            <h2>Delete one to make room</h2>
            <p className="small muted">Stopping isn't enough. Each asks before it deletes anything.</p>
            <div className="sheet">
              {home.environments.map((environment) => (
                <div key={environment.id} className="line">
                  <Box tone={stateOf(environment).tone} />
                  <div className="grow">
                    <NavLink className="mono" to={`/environments/${encodeURIComponent(environment.name)}`} onClick={close}>
                      {environment.name}
                    </NavLink>
                    <p className="small muted">
                      {stateOf(environment).short} · holds{" "}
                      {sizeWords({ ...environment, disk_gib: environment.disk.size_gib })}
                    </p>
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}
        <div className="line">
          {!room.none && (
            <button className="primary" onClick={() => ask("create")}>
              New environment
            </button>
          )}
          <button onClick={close}>Close</button>
        </div>
      </div>
    </Dialog>
  );
}

const FIRST = {
  environments: "The number of environments runs out first.",
  vcpus: "vCPUs run out first.",
  memory_mib: "Memory runs out first.",
  disk_gib: "Disk runs out first.",
};
