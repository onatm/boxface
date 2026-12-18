import { type FormEvent, useEffect, useState } from "react";
import { Link } from "react-router";

import {
  api,
  type CreateEnvironment,
  type Disposal,
  type EnvironmentView,
  type OperationView,
  type ProfileHistory,
  type Step,
  follow,
} from "../api";
import { Badge, Command, Pending, mib, reason, shortImage, useStatus } from "../ui";
import { useLoad } from "../useLoad";

const STEPS: Record<Step, string> = {
  create_disk: "Make the data disk",
  create_network: "Set up the network",
  start_vm: "Start the VM",
  wait_ready: "Wait for the guest agent",
  stop_vm: "Stop the VM",
  remove_network: "Remove the network",
  purge_disk: "Purge the data disk",
};

/** States an environment passes through on its way somewhere: the list reloads while one is in them. */
const MOVING = new Set(["pending", "starting", "stopping", "deleting"]);

/** Everything the page reads: each profile's history too, to name the revision behind a drive. */
async function load() {
  const [environments, images, templates, profiles] = await Promise.all([
    api.environments(),
    api.images(),
    api.templates(),
    api.profiles(),
  ]);
  const histories = await Promise.all(profiles.map((profile) => api.profile(profile.name)));
  return { environments, images, templates, histories };
}

/** An operation being followed: what it is doing to which environment, and the steps done so far. */
interface Following {
  operation: OperationView;
  label: string;
  steps: Step[];
}

export function Environments() {
  const [loaded, reload] = useLoad(load);
  const say = useStatus();
  const [following, setFollowing] = useState<Following[]>([]);
  const [creating, setCreating] = useState(false);

  const moving =
    loaded.state === "loaded" && loaded.value.environments.some((e) => MOVING.has(e.observed.state));
  useEffect(() => {
    if (!moving) return;
    const timer = setInterval(reload, 2000);
    return () => clearInterval(timer);
  }, [moving, reload]);

  /** Starts an operation and follows it to its end, saying how it ended. */
  const run = async (label: string, start: () => Promise<OperationView>) => {
    say(null);
    let operation: OperationView;
    try {
      operation = await start();
    } catch (error) {
      say({ kind: "error", text: reason(error) });
      return false;
    }
    setFollowing((list) => [...list, { operation, label, steps: [] }]);
    reload();
    const ended = await follow(operation, (done) =>
      setFollowing((list) =>
        list.map((f) => (f.operation.id === operation.id ? { ...f, steps: [...f.steps, done.step] } : f)),
      ),
    ).catch((error: unknown) => {
      say({ kind: "error", text: reason(error) });
      return null;
    });
    setFollowing((list) => list.filter((f) => f.operation.id !== operation.id));
    reload();
    if (ended?.state === "succeeded") say({ kind: "ok", text: `${label}: done.` });
    if (ended?.state === "failed") {
      const error = ended.error;
      const where = error.failure === "step" ? ` at "${STEPS[error.step]}"` : "";
      say({ kind: "error", text: `${label} failed${where}: ${error.message}` });
    }
    return ended?.state === "succeeded";
  };

  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const { environments, images, templates, histories } = loaded.value;
  const main = images.find((image) => image.aliases.includes("main"))?.id;

  return (
    <>
      <h1>Environments</h1>
      <p className="lead">
        Each is a VM with its own data disk, made from a <Link to="/template">template</Link>. Stopping keeps
        everything; deleting keeps the data disk unless you purge it.
      </p>
      {!creating && (
        <button className="primary" onClick={() => setCreating(true)}>
          New environment
        </button>
      )}
      {creating && (
        <Create
          templates={templates}
          profiles={histories}
          cancel={() => setCreating(false)}
          create={async (body) => {
            setCreating(false);
            await run(`Creating ${body.name}`, () => api.create(body));
          }}
        />
      )}
      {following.map((f) => (
        <Progress key={f.operation.id} following={f} />
      ))}
      {environments.length === 0 && following.length === 0 && <p className="muted">None yet.</p>}
      {environments.map((environment) => (
        <Environment
          key={environment.id}
          environment={environment}
          main={main}
          histories={histories}
          busy={following.some((f) => f.operation.environment === environment.id)}
          run={run}
        />
      ))}
    </>
  );
}

function Progress({ following }: { following: Following }) {
  return (
    <div className="card" aria-live="polite">
      <strong>{following.label}…</strong>
      <ul className="steps">
        {following.steps.map((step, i) => (
          <li key={i}>✓ {STEPS[step]}</li>
        ))}
      </ul>
    </div>
  );
}

function stateBadge(environment: EnvironmentView) {
  const observed = environment.observed;
  switch (observed.state) {
    case "running":
      return <Badge kind="ok">running</Badge>;
    case "error":
      return <Badge kind="warn">error</Badge>;
    case "stopped":
      return observed.cause ? <Badge kind="warn">stopped: {observed.cause.cause.replace("_", " ")}</Badge> : <Badge>stopped</Badge>;
    default:
      return <Badge>{observed.state}…</Badge>;
  }
}

/** The profile behind a drive, and whether a newer revision of it is ready. */
function profileOf(drive: string | null, histories: ProfileHistory[]) {
  if (drive === null) return null;
  for (const history of histories) {
    const revision = history.revisions.find((r) => r.drive === drive);
    if (revision) {
      const newer = history.revisions.find((r) => r.number > revision.number && r.build.state === "ready");
      return { name: history.name, number: revision.number, newer: newer?.number };
    }
  }
  return { name: "a removed profile", number: null, newer: undefined };
}

function Environment({
  environment,
  main,
  histories,
  busy,
  run,
}: {
  environment: EnvironmentView;
  main: string | undefined;
  histories: ProfileHistory[];
  busy: boolean;
  run: (label: string, start: () => Promise<OperationView>) => Promise<boolean>;
}) {
  const [deleting, setDeleting] = useState(false);
  const { id, name, observed } = environment;
  const profile = profileOf(environment.profile, histories);
  const stopped = observed.state === "stopped" || observed.state === "error";
  const running = observed.state === "running";
  return (
    <article className="card environment" id={name}>
      <div className="environment-head">
        <h2>{name}</h2>
        {stateBadge(environment)}
        <span className="actions">
          {stopped && (
            <button disabled={busy} onClick={() => void run(`Starting ${name}`, () => api.start(id))}>
              Start
            </button>
          )}
          {running && (
            <button disabled={busy} onClick={() => void run(`Stopping ${name}`, () => api.stop(id))}>
              Stop
            </button>
          )}
          {!deleting && (
            <button className="danger" disabled={busy} onClick={() => setDeleting(true)}>
              Delete…
            </button>
          )}
        </span>
      </div>
      {observed.state === "error" && <p className="hint warn">{observed.message}</p>}
      {observed.state === "stopped" && observed.cause?.cause === "start_failed" && (
        <p className="hint warn">{observed.cause.message}</p>
      )}
      <p className="muted">
        {environment.vcpus} vCPU · {mib(environment.memory_mib)} memory · {environment.disk.size_gib} GiB disk ·{" "}
        image <span className="mono">{shortImage(environment.image)}</span>{" "}
        {main && environment.image !== main && <Badge kind="warn">main has moved</Badge>}
        {" · "}
        {profile === null ? (
          "no profile"
        ) : (
          <>
            profile {profile.name}
            {profile.number !== null && ` r${profile.number}`}{" "}
            {profile.newer !== undefined && <Badge kind="main">r{profile.newer} ready</Badge>}
          </>
        )}
      </p>
      {(main && environment.image !== main) || profile?.newer !== undefined ? (
        <p className="hint">
          An environment keeps the image and profile it was made with; a new environment gets the newer ones.
        </p>
      ) : null}
      {running && <Command text={`boxfacectl connect ${name}`} />}
      {deleting && (
        <Delete
          name={name}
          cancel={() => setDeleting(false)}
          remove={async (disk) => {
            setDeleting(false);
            await run(`Deleting ${name}`, () => api.remove(id, disk));
          }}
        />
      )}
    </article>
  );
}

/** Asks what happens to the data disk: there is no default, so it is always chosen. */
function Delete({
  name,
  cancel,
  remove,
}: {
  name: string;
  cancel: () => void;
  remove: (disk: Disposal) => Promise<void>;
}) {
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const disk = new FormData(event.currentTarget).get("disk") as Disposal;
    void remove(disk);
  };
  return (
    <form className="stack confirm-delete" onSubmit={submit}>
      <fieldset>
        <legend>Delete {name}, and its data disk?</legend>
        <label className="inline">
          <input type="radio" name="disk" value="retain" required /> Keep the disk on the host, until you purge it
          by the environment's id
        </label>
        <label className="inline">
          <input type="radio" name="disk" value="purge" /> Purge the disk, and everything on it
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

function Create({
  templates,
  profiles,
  cancel,
  create,
}: {
  templates: { name: string; vcpus?: number; memory_mib?: number; disk_gib?: number; profile?: string | null }[];
  profiles: ProfileHistory[];
  cancel: () => void;
  create: (body: CreateEnvironment) => Promise<void>;
}) {
  const [templateName, setTemplateName] = useState(
    templates.some((t) => t.name === "default") ? "default" : (templates[0]?.name ?? ""),
  );
  const template = templates.find((t) => t.name === templateName);
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const body: CreateEnvironment = { name: String(form.get("name")) };
    if (templateName) body.template = templateName;
    const profile = String(form.get("profile"));
    if (profile === "-") body.profile = null;
    else if (profile !== "") body.profile = profile;
    for (const key of ["vcpus", "memory_mib", "disk_gib"] as const) {
      const value = String(form.get(key) ?? "");
      if (value !== "") body[key] = Number(value);
    }
    void create(body);
  };
  const ready = profiles.filter((p) => p.revisions.some((r) => r.build.state === "ready"));
  return (
    <form className="card stack" onSubmit={submit} autoComplete="off">
      <h2>New environment</h2>
      <label>
        Name
        <input name="name" required pattern="[a-z][a-z0-9-]*" maxLength={63} placeholder="dev" spellCheck={false} />
      </label>
      {templates.length === 0 ? (
        <p className="hint warn">
          There is no template yet: save one on the <Link to="/template">Template</Link> page first.
        </p>
      ) : (
        <label>
          Template
          <select value={templateName} onChange={(event) => setTemplateName(event.target.value)}>
            {templates.map((t) => (
              <option key={t.name}>{t.name}</option>
            ))}
          </select>
        </label>
      )}
      <label>
        Profile
        <select name="profile" defaultValue="">
          <option value="">
            The template's ({template?.profile === undefined ? "none" : (template.profile ?? "none")})
          </option>
          <option value="-">None</option>
          {ready.map((p) => (
            <option key={p.name}>{p.name}</option>
          ))}
        </select>
      </label>
      <div className="row">
        <label>
          vCPUs
          <input name="vcpus" type="number" min={1} placeholder={String(template?.vcpus ?? "")} />
        </label>
        <label>
          Memory (MiB)
          <input name="memory_mib" type="number" min={1} placeholder={String(template?.memory_mib ?? "")} />
        </label>
        <label>
          Disk (GiB)
          <input name="disk_gib" type="number" min={1} placeholder={String(template?.disk_gib ?? "")} />
        </label>
      </div>
      <p className="hint">What you leave empty comes from the template.</p>
      <div className="buttons">
        <button className="primary" disabled={templates.length === 0}>
          Create
        </button>
        <button type="button" onClick={cancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}
