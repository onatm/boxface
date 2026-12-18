import { type FormEvent, useEffect, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";

import { api, type Disposal, type EnvironmentView, type OperationView } from "../api";
import { MOVING, canStart, changes, packagesOf, profileOf, stateOf } from "../describe";
import { Progress, useOperations } from "../operations";
import { Command, Dot, Pending, Say, ago, day, imageLine, mib, shortImage, useAction } from "../ui";
import { useLoad } from "../useLoad";
import { type Home, loadHome } from "./Environments";

/** One environment: how to get in, what it holds, its size, and starting, stopping or deleting it. */
export function Environment() {
  const name = useParams().name ?? "";
  const [loaded, reload] = useLoad(loadHome);
  const operations = useOperations();

  const environment = loaded.state === "loaded" ? loaded.value.environments.find((e) => e.name === name) : undefined;
  const moving =
    environment !== undefined &&
    (MOVING.has(environment.observed.state) || operations.of(environment.id)?.ended === "running");
  useEffect(() => {
    if (!moving) return;
    const timer = setInterval(reload, 2000);
    return () => clearInterval(timer);
  }, [moving, reload]);

  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  if (!environment) {
    return (
      <>
        <Crumbs name={name} />
        <p className="muted">You have no environment named {name}, or it was deleted.</p>
      </>
    );
  }
  return <Loaded environment={environment} home={loaded.value} reload={reload} />;
}

function Crumbs({ name }: { name: string }) {
  return (
    <p className="crumbs">
      <Link to="/">Environments</Link> / {name}
    </p>
  );
}

function Loaded({ environment, home, reload }: { environment: EnvironmentView; home: Home; reload: () => void }) {
  const operations = useOperations();
  const navigate = useNavigate();
  const action = useAction();
  const [deleting, setDeleting] = useState(false);
  const { id, name } = environment;
  const followed = operations.of(id);
  const state = stateOf(environment);
  const running = environment.observed.state === "running";
  const busy = followed?.ended === "running" || MOVING.has(environment.observed.state);

  const begin = async (start: () => Promise<OperationView>, after?: () => void) => {
    action.clear();
    let began = false;
    const result = await operations.start(async () => {
      const operation = await start();
      began = true;
      return operation;
    }, reload);
    if (!result.ok && !began && result.error) action.fail(result.error);
    if (result.ok) after?.();
  };

  return (
    <>
      <Crumbs name={name} />
      <div className="page-head">
        <div className="title-line">
          <h1 className="mono">{name}</h1>
          <span className={`pill ${followed?.ended === "running" ? "moving" : state.tone}`}>
            <Dot tone={followed?.ended === "running" ? "moving" : state.tone} />
            {state.title}
          </span>
        </div>
        <div className="buttons">
          {running && (
            <button disabled={busy} onClick={() => void begin(() => api.stop(id))}>
              Stop
            </button>
          )}
          {canStart(environment) && (
            <button className="primary" disabled={busy} onClick={() => void begin(() => api.start(id))}>
              Start
            </button>
          )}
          {!deleting && (
            <button className="danger" disabled={busy} onClick={() => setDeleting(true)}>
              Delete…
            </button>
          )}
        </div>
      </div>
      {state.detail && !followed && <p className={state.tone === "bad" ? "said error" : "muted"}>{state.detail}</p>}
      {followed && <Progress followed={followed} />}
      <Say said={action.said} />
      {deleting && (
        <Delete
          environment={environment}
          cancel={() => setDeleting(false)}
          remove={(disk) =>
            void begin(
              () => api.remove(id, disk),
              () => navigate("/"),
            ).then(() => setDeleting(false))
          }
        />
      )}

      <div className="split">
        <GetIn environment={environment} />
        <section className="card stack">
          <h2>Size</h2>
          <dl className="facts">
            <dt>vCPUs</dt>
            <dd>{environment.vcpus}</dd>
            <dt>Memory</dt>
            <dd>{mib(environment.memory_mib)}</dd>
            <dt>Data disk</dt>
            <dd>{environment.disk.size_gib} GiB</dd>
            <dt>Made</dt>
            <dd>{day(environment.created_at)}</dd>
          </dl>
        </section>
      </div>
      <Inside environment={environment} home={home} />
    </>
  );
}

/** Connecting: the command, the terminals open in it, what listens in it, and SSH. */
function GetIn({ environment }: { environment: EnvironmentView }) {
  const { id, name } = environment;
  const running = environment.observed.state === "running";
  const [inside, reload] = useLoad(async () =>
    running ? { terminals: await api.terminals(id), ports: await api.ports(id) } : null,
  );
  useEffect(() => {
    reload();
    if (!running) return;
    const timer = setInterval(reload, 5000);
    return () => clearInterval(timer);
  }, [running, reload]);

  return (
    <section className="card stack">
      <h2>Get in</h2>
      <div className="stack tight">
        <div className="label">Terminal</div>
        <Command text={`boxfacectl connect ${name}`} />
        <p className="hint">{running ? "Attaches to its terminal." : "Starts it, then attaches to its terminal."}</p>
        {inside.state === "loaded" && inside.value && inside.value.terminals.length > 0 && (
          <ul className="lines">
            {inside.value.terminals.map((terminal) => (
              <Terminal key={terminal.name} environment={id} terminal={terminal} closed={reload} />
            ))}
          </ul>
        )}
      </div>
      {running && (
        <div className="stack tight">
          <div className="label">Listening inside it</div>
          {inside.state === "loaded" && inside.value && inside.value.ports.length === 0 && (
            <p className="muted">Nothing listens yet.</p>
          )}
          {inside.state === "loaded" && inside.value && inside.value.ports.length > 0 && (
            <>
              <ul className="ports">
                {[...inside.value.ports]
                  .sort((a, b) => Number(!a.program) - Number(!b.program) || a.port - b.port)
                  .map((port) => (
                    <li key={`${port.address}:${port.port}`}>
                      <span className="mono strong">{port.port}</span>{" "}
                      <span className="muted">{port.program ?? "a system service"}</span>
                    </li>
                  ))}
              </ul>
              <p className="hint">
                Reach one from your computer with{" "}
                <code>
                  boxfacectl connect {name} --forward {inside.value.ports.find((p) => p.program)?.port ?? "PORT"}
                </code>
                .
              </p>
            </>
          )}
        </div>
      )}
      <div className="stack tight">
        <div className="label">SSH, for editors and file copies</div>
        <Command text={`ssh ${name}.boxface`} />
        <p className="hint">
          Once, on your computer: <code>boxfacectl ssh-config --user dev &gt; ~/.ssh/boxface</code>, with{" "}
          <code>Include ~/.ssh/boxface</code> in <code>~/.ssh/config</code>. The user is the image's.
        </p>
      </div>
    </section>
  );
}

function Terminal({
  environment,
  terminal,
  closed,
}: {
  environment: string;
  terminal: Awaited<ReturnType<typeof api.terminals>>[number];
  closed: () => void;
}) {
  const action = useAction();
  const [closing, setClosing] = useState(false);
  const program = terminal.argv.join(" ");
  return (
    <li>
      <span>
        <span className="mono">{terminal.name}</span> · {program}
      </span>
      <span className="muted">
        {terminal.clients === 0 ? "nobody attached" : `${terminal.clients} attached`} · for {ago(terminal.started_at)}{" "}
        {!closing ? (
          <button className="small-button" onClick={() => setClosing(true)}>
            Close…
          </button>
        ) : (
          <>
            <button
              className="small-button danger"
              disabled={action.busy}
              onClick={() =>
                void action.run(() => api.closeTerminal(environment, terminal.name)).then((ok) => ok && closed())
              }
            >
              End {terminal.argv[0] ?? "it"}
            </button>{" "}
            <button className="small-button" onClick={() => setClosing(false)}>
              Keep it
            </button>
          </>
        )}
      </span>
      <Say said={action.said} />
    </li>
  );
}

/** The system and the tools it was made with, and what a new environment would get instead. */
function Inside({ environment, home }: { environment: EnvironmentView; home: Home }) {
  const profile = profileOf(environment.profile, home.histories);
  const main = home.images.find((image) => image.aliases.includes("main"));
  const packages = profile?.revision ? packagesOf(profile.revision.spec) : null;
  return (
    <section className="card stack">
      <h2>What's inside</h2>
      <div className="split even">
        <div className="stack tight">
          <div className="label">System</div>
          <div>{imageLine(environment.image, home.images)}</div>
          <div className="mono muted small">{shortImage(environment.image)}</div>
          {main && environment.image !== main.id && (
            <p className="warn small">main has moved on to a newer image. This environment keeps its own.</p>
          )}
        </div>
        <div className="stack tight">
          <div className="label">Tools</div>
          {profile === null && <p className="muted">No profile: the system alone.</p>}
          {profile && !profile.revision && <p className="muted">From a profile that was removed.</p>}
          {profile?.revision && (
            <>
              <div>
                <Link to={`/profiles/${encodeURIComponent(profile.name)}`}>{profile.name}</Link>, revision{" "}
                {profile.revision.number}
              </div>
              {packages ? (
                <div className="chips">
                  {packages.map((p) => (
                    <span key={p} className="chip">
                      {p}
                    </span>
                  ))}
                </div>
              ) : (
                <p className="muted">A Home Manager module.</p>
              )}
              {profile.newer && (
                <p className="warn small">
                  Revision {profile.newer.number} is ready: {changes(profile.revision.spec, profile.newer.spec) || "a rebuild"}.
                  New environments get it.
                </p>
              )}
            </>
          )}
        </div>
      </div>
    </section>
  );
}

/** Asks what happens to the data disk: there is no default, so it is always chosen. */
function Delete({
  environment,
  cancel,
  remove,
}: {
  environment: EnvironmentView;
  cancel: () => void;
  remove: (disk: Disposal) => void;
}) {
  const { name } = environment;
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    remove(new FormData(event.currentTarget).get("disk") as Disposal);
  };
  return (
    <form className="card stack confirm-delete" onSubmit={submit}>
      <fieldset>
        <legend>
          Delete {name}? Its VM goes. Its {environment.disk.size_gib} GiB data disk:
        </legend>
        <label className="inline">
          <input type="radio" name="disk" value="retain" required /> Keep it on the host, until purged with the
          environment's id, <span className="mono">{environment.id}</span>
        </label>
        <label className="inline">
          <input type="radio" name="disk" value="purge" /> Purge it, and everything on it
        </label>
      </fieldset>
      <div className="buttons">
        <button className="danger">Delete {name}</button>
        <button type="button" onClick={cancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}
