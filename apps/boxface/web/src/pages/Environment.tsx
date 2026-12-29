import { type FormEvent, useEffect, useState } from "react";
import { Link, useNavigate } from "react-router";

import {
  type Disposal,
  type EnvironmentView,
  type ListeningPortView,
  type OperationView,
  type TerminalView,
  api,
} from "../api";
import { MOVING, canStart, changes, packagesOf, profileOf, stateOf } from "../describe";
import { useHome } from "../home";
import { Progress, useOperations } from "../operations";
import { programOf } from "../Rail";
import { sizeWords } from "../room";
import { Box, Command, CommandRow, Dialog, Say, Segments, ago, day, imageLine, shortImage, useAction } from "../ui";
import { useLoad } from "../useLoad";

/** One environment: its state, the way in, what runs inside, what it is made from, and the way out. */
export function Environment({ environment }: { environment: EnvironmentView }) {
  const { reload } = useHome();
  const operations = useOperations();
  const navigate = useNavigate();
  const action = useAction();
  const [asking, setAsking] = useState<"stop" | "delete" | null>(null);
  const { id, name } = environment;
  const followed = operations.of(id);
  const state = stateOf(environment);
  const running = environment.observed.state === "running";
  const moving = MOVING.has(environment.observed.state);
  const busy = followed?.ended === "running" || moving;

  const [inside, look] = useLoad(async () =>
    running ? { terminals: await api.terminals(id), ports: await api.ports(id) } : null,
  );
  useEffect(() => {
    look();
    if (!running) return;
    const timer = setInterval(look, 5000);
    return () => clearInterval(timer);
  }, [running, look]);
  const terminals = (inside.state === "loaded" && inside.value?.terminals) || [];
  const ports = (inside.state === "loaded" && inside.value?.ports) || [];

  const begin = async (start: () => Promise<OperationView>, after?: () => void) => {
    action.clear();
    setAsking(null);
    let began = false;
    const result = await operations.start(async () => {
      const operation = await start();
      began = true;
      return operation;
    }, reload);
    if (!began && result.error) action.fail(result.error);
    if (result.ok) after?.();
  };

  return (
    <>
      <div className="line">
        <Box tone={state.tone} large />
        <h1 className="name grow">
          <span className="mono">{name}</span> {state.is}
        </h1>
        {running && (
          <button disabled={busy} onClick={() => setAsking("stop")}>
            Stop…
          </button>
        )}
        {canStart(environment) && (
          <button className="primary" disabled={busy} onClick={() => void begin(() => api.start(id))}>
            {state.tone === "bad" ? "Start again" : "Start"}
          </button>
        )}
      </div>
      {state.detail && !followed && <p className="prose">{state.detail}</p>}
      {followed && <Progress followed={followed} />}
      {busy && <p className="small muted">You can leave this page. It goes on without you.</p>}
      <Say said={action.said} />

      {running && (
        <section className="col">
          <h2>Running inside</h2>
          {inside.state === "failed" && <p className="said error" role="alert">{inside.error.message}</p>}
          {inside.state === "loaded" && inside.value && (
            <Inside environment={environment} terminals={terminals} ports={ports} reload={look} />
          )}
        </section>
      )}
      <Connect name={name} running={running} moving={moving} terminals={terminals} />
      <MadeFrom environment={environment} />

      <div className="line">
        <p className="small muted grow">
          Created {day(environment.created_at)}. Deleting frees its place, and asks whether to keep its disk.
        </p>
        <button className="danger" disabled={busy} onClick={() => setAsking("delete")}>
          Delete…
        </button>
      </div>

      {asking === "stop" && (
        <Stop
          name={name}
          terminals={terminals}
          ports={ports}
          close={() => setAsking(null)}
          stop={() => void begin(() => api.stop(id))}
        />
      )}
      {asking === "delete" && (
        <Delete
          environment={environment}
          close={() => setAsking(null)}
          remove={(disk) =>
            void begin(
              () => api.remove(id, disk),
              () => {
                if (window.location.pathname === `/environments/${encodeURIComponent(name)}`) {
                  navigate("/", { state: { deleted: id } });
                }
              },
            )
          }
        />
      )}
    </>
  );
}

/** The port here for one in there. An ordinary user can't listen below 1024 here, so those move up: 22 to 8022. */
const portHere = (port: number) => (port < 1024 ? port + 8000 : port);

const WAYS = ["Terminal", "One command", "Copy a file", "Editor"] as const;

/** The commands that get in: one way shown at a time, the terminal first, and SSH last, for what needs it. */
function Connect({
  name,
  running,
  moving,
  terminals,
}: {
  name: string;
  running: boolean;
  moving: boolean;
  terminals: TerminalView[];
}) {
  const [way, setWay] = useState<(typeof WAYS)[number]>("Terminal");
  const main = terminals.find((terminal) => terminal.name === "main");
  return (
    <section className="col">
      <div className="line">
        <h2 className="grow">{running ? "Connect" : moving ? "Connect once it runs" : "Or start it by connecting"}</h2>
        <Segments label="Way in" options={WAYS} value={way} choose={setWay} />
      </div>
      {way === "Terminal" && (
        <>
          <Command text={`boxfacectl connect ${name}`} primary={running} />
          {main && <p className="small muted">Joins the terminal where {programOf(main.argv)} is running.</p>}
        </>
      )}
      {way === "One command" && (
        <div className="sheet">
          <CommandRow
            what="Run a command in its home, and exit with its code"
            parts={[`boxfacectl exec ${name} -- `, { field: "Command", hint: "git status", raw: true }]}
            primary={running}
          />
        </div>
      )}
      {way === "Copy a file" && (
        <>
          <div className="sheet">
            <CommandRow
              what={`Copy a file into ${name}'s home`}
              parts={["boxfacectl cp ", { field: "File on your computer", hint: "data.csv" }, ` ${name}:`]}
            />
            <CommandRow
              what="Copy one back, to the directory you are in"
              parts={[`boxfacectl cp ${name}:`, { field: `File in ${name}`, hint: "work/out.csv" }, " ."]}
            />
          </div>
          <p className="small muted">A copy that breaks goes on from where it stopped.</p>
        </>
      )}
      {way === "Editor" && <Editor name={name} running={running} />}
      {!running && !moving && <p className="small muted">Its disk keeps everything. No terminals or ports until it runs.</p>}
    </section>
  );
}

/** SSH, for tools that speak it: set up by hand, since boxfacectl never edits ~/.ssh/config. */
function Editor({ name, running }: { name: string; running: boolean }) {
  return (
    <>
      <p className="muted">Only for editors and tools that use SSH, such as VS Code or rsync. Set it up on your computer:</p>
      <div className="sheet">
        <CommandRow
          step={1}
          what="Write down your environments for SSH"
          parts={["boxfacectl ssh-config --user dev > ~/.ssh/boxface"]}
          note="dev is the user in Boxface's own images."
        />
        <CommandRow
          step={2}
          what="Have SSH read that file. Once per computer"
          parts={[
            `printf 'Include ~/.ssh/boxface\\n%s\\n' "$(cat ~/.ssh/config)" > ~/.ssh/config.new && mv ~/.ssh/config.new ~/.ssh/config`,
          ]}
        />
        <CommandRow
          step={3}
          what={`Put your public key in ${name}`}
          parts={[
            `boxfacectl exec -i ${name} -- sh -c 'umask 077; mkdir -p ~/.ssh; cat >> ~/.ssh/authorized_keys' < ~/.ssh/id_ed25519.pub`,
          ]}
          note="Each new environment needs 1 and 3 again. Your key may have another name than id_ed25519.pub."
        />
      </div>
      <p className="muted">
        Then connect to the SSH host <span className="mono">{name}.boxface</span>, or:
      </p>
      <Command text={`ssh ${name}.boxface`} primary={running} />
    </>
  );
}

/** The terminals open in it, then what listens in it: named programs first. */
function Inside({
  environment,
  terminals,
  ports,
  reload,
}: {
  environment: EnvironmentView;
  terminals: TerminalView[];
  ports: ListeningPortView[];
  reload: () => void;
}) {
  // Its sshd is always there, and reached another way.
  const forwarded = ports.filter((port) => port.port !== 22);
  if (terminals.length === 0 && forwarded.length === 0) {
    return <p className="muted">No terminals open, and nothing listening.</p>;
  }
  return (
    <div className="sheet">
      {terminals.map((terminal) => (
        <Terminal key={`terminal-${terminal.name}`} environment={environment.id} terminal={terminal} closed={reload} />
      ))}
      {[...forwarded]
        .sort((a, b) => Number(!a.program) - Number(!b.program) || a.port - b.port)
        .map((port) => (
          <CommandRow
            key={`${port.address}:${port.port}`}
            what={
              <>
                {port.program ? <b className="mono">{port.program}</b> : "A system service"} on {port.port}, opens at{" "}
                <b>localhost:{portHere(port.port)}</b> on your computer
              </>
            }
            parts={[
              `boxfacectl connect ${environment.name} --forward ${portHere(port.port) === port.port ? port.port : `${portHere(port.port)}:${port.port}`}`,
            ]}
          />
        ))}
    </div>
  );
}

function Terminal({
  environment,
  terminal,
  closed,
}: {
  environment: string;
  terminal: TerminalView;
  closed: () => void;
}) {
  const action = useAction();
  const [closing, setClosing] = useState(false);
  const attached = terminal.clients === 0 ? "nobody attached" : `${terminal.clients} attached`;
  return (
    <div className="line">
      <div className="grow">
        <b className="mono">{terminal.name}</b>, running <span className="mono">{terminal.argv.join(" ")}</span>
        <p className="small muted">
          Open for {ago(terminal.started_at)}, {attached}
        </p>
        <Say said={action.said} />
      </div>
      {!closing ? (
        <button aria-label={`Close ${terminal.name}`} onClick={() => setClosing(true)}>
          Close…
        </button>
      ) : (
        <>
          <button
            className="danger"
            disabled={action.busy}
            onClick={() => void action.run(() => api.closeTerminal(environment, terminal.name)).then((ok) => ok && closed())}
          >
            End {programOf(terminal.argv)}
          </button>
          <button onClick={() => setClosing(false)}>Keep it</button>
        </>
      )}
    </div>
  );
}

/** Its size, system and tools, and what a new environment would get instead. */
function MadeFrom({ environment }: { environment: EnvironmentView }) {
  const { home } = useHome();
  const profile = profileOf(environment.profile, home.histories);
  const main = home.images.find((image) => image.aliases.includes("main"));
  const packages = profile?.revision ? packagesOf(profile.revision.spec) : null;
  return (
    <section className="col">
      <h2>Made from</h2>
      <div className="sheet">
        <div className="line">
          <span className="muted key">Size</span>
          <span className="grow">{sizeWords({ ...environment, disk_gib: environment.disk.size_gib })}</span>
        </div>
        <div className="line">
          <span className="muted key">System</span>
          <div className="grow">
            {imageLine(environment.image, home.images)}
            <p className="small muted mono">{shortImage(environment.image)}</p>
            {main && environment.image !== main.id && (
              <p className="small warn">main has moved on to a newer image. {environment.name} keeps its own.</p>
            )}
          </div>
        </div>
        <div className="line">
          <span className="muted key">Tools</span>
          <div className="grow">
            {profile === null && "None: the system alone"}
            {profile && !profile.revision && "From a profile that was removed"}
            {profile?.revision && (
              <>
                <Link to={`/profiles/${encodeURIComponent(profile.name)}`}>{profile.name}</Link>, revision{" "}
                {profile.revision.number}
                <p className="small muted">{packages ? packages.join(", ") : "A Home Manager module"}</p>
                {profile.newer && (
                  <p className="small warn">
                    Revision {profile.newer.number} is ready:{" "}
                    {changes(profile.revision.spec, profile.newer.spec) || "a rebuild"}. New environments get it;{" "}
                    {environment.name} keeps {profile.revision.number}.
                  </p>
                )}
              </>
            )}
          </div>
        </div>
      </div>
    </section>
  );
}

/** Asks before stopping, naming what ends. */
function Stop({
  name,
  terminals,
  ports,
  close,
  stop,
}: {
  name: string;
  terminals: TerminalView[];
  ports: ListeningPortView[];
  close: () => void;
  stop: () => void;
}) {
  const ends = [
    ...terminals.map((terminal) => `${programOf(terminal.argv)}, open for ${ago(terminal.started_at)}`),
    ...ports.flatMap((port) => (port.program ? [`${port.program}, on ${port.port}`] : [])),
  ];
  return (
    <Dialog label={`Stop ${name}`} close={close}>
      <div className="col loose">
        <h1>Stop {name}?</h1>
        {ends.length > 0 ? (
          <div>
            <p>Everything running in it ends:</p>
            <ul className="mono small">
              {ends.map((end) => (
                <li key={end}>{end}</li>
              ))}
            </ul>
          </div>
        ) : (
          <p>Everything running in it ends.</p>
        )}
        <p>The disk keeps everything.</p>
        <p className="small muted">
          {name} keeps its place: stopping doesn't make room for another environment.
        </p>
        <div className="line">
          <button className="primary" onClick={stop}>
            Stop {name}
          </button>
          <button onClick={close}>Cancel</button>
        </div>
      </div>
    </Dialog>
  );
}

/** Asks what happens to the data disk: there is no default, so it is always chosen. */
function Delete({
  environment,
  close,
  remove,
}: {
  environment: EnvironmentView;
  close: () => void;
  remove: (disk: Disposal) => void;
}) {
  const { name } = environment;
  const [disk, setDisk] = useState<Disposal | null>(null);
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (disk) remove(disk);
  };
  return (
    <Dialog label={`Delete ${name}`} close={close}>
      <form className="col loose" onSubmit={submit}>
        <h1>Delete {name}?</h1>
        <p>
          Its VM goes, and its place is free again. What about its {environment.disk.size_gib} GiB disk?
        </p>
        <fieldset>
          <legend>Choose one</legend>
          <label className="choice">
            <input type="radio" name="disk" checked={disk === "retain"} onChange={() => setDisk("retain")} />
            <span>
              <b>Keep the disk on the host</b>
              <span className="small">
                It still counts toward the disk limit. Purging it later needs the environment's id,{" "}
                <span className="mono">{environment.id}</span>.
              </span>
            </span>
          </label>
          <label className="choice">
            <input type="radio" name="disk" checked={disk === "purge"} onChange={() => setDisk("purge")} />
            <span>
              <b>Purge the disk</b>
              <span className="small">Everything on it is gone for good.</span>
            </span>
          </label>
        </fieldset>
        <div className="line">
          <button className="danger" disabled={disk === null}>
            Delete {name}
          </button>
          <button type="button" onClick={close}>
            Cancel
          </button>
        </div>
      </form>
    </Dialog>
  );
}
