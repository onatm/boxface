import { type FormEvent, useEffect, useState } from "react";
import { Link } from "react-router";

import {
  api,
  type Capabilities,
  type CreateEnvironment,
  type EnvironmentView,
  type ImageView,
  type OperationView,
  type ProfileHistory,
  type TemplateView,
} from "../api";
import { DEFAULT, MOVING, canStart, defaults, latestReady, profileOf, stateOf } from "../describe";
import { Progress, useOperations } from "../operations";
import { Dot, FromTerminal, Pending, Say, imageName, mib, shortImage, useAction } from "../ui";
import { useLoad } from "../useLoad";
import { FirstRun } from "./FirstRun";

/** Everything the page reads: each profile's history too, to name the revision behind a drive. */
export async function loadHome() {
  const [environments, images, templates, profiles, capabilities] = await Promise.all([
    api.environments(),
    api.images(),
    api.templates(),
    api.profiles(),
    api.capabilities(),
  ]);
  const histories = await Promise.all(profiles.map((profile) => api.profile(profile.name)));
  return { environments, images, templates, histories, capabilities };
}

export type Home = Awaited<ReturnType<typeof loadHome>>;

/** The home page: the caller's environments, the room left, and what a new one gets. */
export function Environments() {
  const [loaded, reload] = useLoad(loadHome);
  const operations = useOperations();
  const [creating, setCreating] = useState(false);

  const moving =
    loaded.state === "loaded" &&
    loaded.value.environments.some(
      (e) => MOVING.has(e.observed.state) || operations.of(e.id)?.ended === "running",
    );
  useEffect(() => {
    if (!moving) return;
    const timer = setInterval(reload, 2000);
    return () => clearInterval(timer);
  }, [moving, reload]);

  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const home = loaded.value;
  const { environments, images, templates } = home;
  const main = images.some((image) => image.aliases.includes("main"));
  const saved = defaults(templates);

  if (environments.length === 0 && (!main || !saved)) return <FirstRun home={home} reload={reload} />;

  return (
    <>
      <div className="page-head">
        <div>
          <h1>Environments</h1>
          <p className="lead">Your VMs, each with its own data disk. Stopping one keeps everything.</p>
        </div>
        {!creating && (
          <button className="primary" onClick={() => setCreating(true)}>
            New environment
          </button>
        )}
      </div>
      <Room environments={environments} capabilities={home.capabilities} />
      {creating && <Create home={home} done={() => setCreating(false)} reload={reload} />}
      {environments.length === 0 ? (
        !creating && (
          <div className="card empty">
            <p>No environments yet.</p>
            <button className="primary" onClick={() => setCreating(true)}>
              Make your first
            </button>
          </div>
        )
      ) : (
        <div className="card flush table-wrap">
          <table className="list">
            <thead>
              <tr>
                <th scope="col" style={{ width: "22%" }}>
                  Name
                </th>
                <th scope="col" style={{ width: "32%" }}>
                  State
                </th>
                <th scope="col" style={{ width: "30%" }}>
                  Inside
                </th>
                <th scope="col" style={{ width: "16%" }}>
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {environments.map((environment) => (
                <Row key={environment.id} environment={environment} home={home} reload={reload} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <Defaults home={home} reload={reload} />
      <FromTerminal commands={["boxfacectl list", "boxfacectl create NAME", "boxfacectl connect NAME"]} />
    </>
  );
}

/** How much of the host's limits the caller's environments take. Limits not set aren't shown. */
function Room({ environments, capabilities }: { environments: EnvironmentView[]; capabilities: Capabilities }) {
  const { limits } = capabilities;
  const sum = (pick: (e: EnvironmentView) => number) => environments.reduce((n, e) => n + pick(e), 0);
  const rows = [
    { label: "Environments", used: environments.length, limit: limits.environments, unit: "" },
    { label: "vCPUs", used: sum((e) => e.vcpus), limit: limits.vcpus, unit: "" },
    { label: "Memory", used: sum((e) => e.memory_mib) / 1024, limit: limits.memory_mib && limits.memory_mib / 1024, unit: " GiB" },
    { label: "Disk", used: sum((e) => e.disk.size_gib), limit: limits.disk_gib, unit: " GiB" },
  ].filter((row) => row.limit !== undefined);
  if (rows.length === 0) return null;
  return (
    <section className="room" aria-label="Room on this host">
      {rows.map(({ label, used, limit, unit }) => {
        const share = limit ? Math.min(1, used / limit) : 0;
        return (
          <div key={label} className="card meter-card">
            <span className="muted">{label}</span>
            <strong>
              {round(used)}
              {unit} <span className="muted">of {round(limit ?? 0)}{unit}</span>
            </strong>
            <span className="meter-track">
              <span className={share > 0.85 ? "meter-fill warn" : "meter-fill"} style={{ width: `${share * 100}%` }} />
            </span>
          </div>
        );
      })}
    </section>
  );
}

const round = (n: number) => Math.round(n * 10) / 10;

function Row({ environment, home, reload }: { environment: EnvironmentView; home: Home; reload: () => void }) {
  const operations = useOperations();
  const action = useAction();
  const { id, name } = environment;
  const followed = operations.of(id);
  const state = stateOf(environment);
  const running = environment.observed.state === "running";
  const busy = followed?.ended === "running" || MOVING.has(environment.observed.state);

  /** Starts an operation; a refusal before it began is said here, a failure after by its progress. */
  const begin = async (start: () => Promise<OperationView>) => {
    action.clear();
    let began = false;
    const result = await operations.start(async () => {
      const operation = await start();
      began = true;
      return operation;
    }, reload);
    if (!result.ok && !began && result.error) action.fail(result.error);
  };

  return (
    <tr>
      <th scope="row">
        <Link className="name" to={`/environments/${encodeURIComponent(name)}`}>
          {name}
        </Link>
        <div className="muted small">
          {environment.vcpus} vCPU · {mib(environment.memory_mib)} · {environment.disk.size_gib} GiB
        </div>
      </th>
      <td>
        <div className={`state ${state.tone}`}>
          <Dot tone={followed?.ended === "running" ? "moving" : state.tone} />
          {state.title}
        </div>
        {followed ? (
          <Progress followed={followed} />
        ) : (
          state.detail && <div className="muted small">{state.detail}</div>
        )}
        <Say said={action.said} />
      </td>
      <td>
        <Inside environment={environment} images={home.images} histories={home.histories} />
      </td>
      <td className="actions">
        {running && (
          <button disabled={busy} onClick={() => void begin(() => api.stop(id))}>
            Stop
          </button>
        )}
        {canStart(environment) && (
          <button disabled={busy} className={state.tone === "bad" ? "primary" : undefined} onClick={() => void begin(() => api.start(id))}>
            Start
          </button>
        )}
        <Link className="button" to={`/environments/${encodeURIComponent(name)}`}>
          Open
        </Link>
      </td>
    </tr>
  );
}

/** What an environment holds: its image and profile, and whether new environments get newer ones. */
export function Inside({
  environment,
  images,
  histories,
}: {
  environment: EnvironmentView;
  images: ImageView[];
  histories: ProfileHistory[];
}) {
  const profile = profileOf(environment.profile, histories);
  const main = images.find((image) => image.aliases.includes("main"));
  return (
    <>
      <div>
        {imageName(environment.image, images)} ·{" "}
        {profile === null ? (
          "no profile"
        ) : (
          <>
            {profile.revision ? (
              <Link to={`/profiles/${encodeURIComponent(profile.name)}`}>{profile.name}</Link>
            ) : (
              profile.name
            )}
            {profile.revision && ` r${profile.revision.number}`}
          </>
        )}
      </div>
      {main && environment.image !== main.id && (
        <div className="warn small">main has moved on: new environments get the newer image.</div>
      )}
      {profile?.newer && (
        <div className="warn small">
          r{profile.newer.number} is ready: new environments get it.
        </div>
      )}
    </>
  );
}

/** What a new environment gets, in one line, and changing it. */
function Defaults({ home, reload }: { home: Home; reload: () => void }) {
  const [editing, setEditing] = useState(false);
  const saved = defaults(home.templates);
  return (
    <section className="card defaults">
      {!editing ? (
        <>
          <div>
            <div className="label">New environments get</div>
            <div>{saved ? gets(saved, home) : "Nothing yet: save the defaults first."}</div>
          </div>
          <button onClick={() => setEditing(true)}>Change the defaults</button>
        </>
      ) : (
        <DefaultsForm
          home={home}
          saved={saved}
          done={(changed) => {
            setEditing(false);
            if (changed) reload();
          }}
        />
      )}
    </section>
  );
}

/** A template in a sentence: image, profile with the revision it gives now, and sizes. */
export function gets(template: TemplateView, home: Pick<Home, "images" | "histories">): string {
  const parts: string[] = [];
  if (template.image) {
    const alias = home.images.some((i) => i.aliases.includes(template.image ?? ""));
    parts.push(alias ? template.image : shortImage(template.image));
  }
  if (template.profile === null || template.profile === undefined) {
    parts.push("no profile");
  } else {
    const history = home.histories.find((h) => h.name === template.profile);
    const ready = history && latestReady(history);
    parts.push(ready ? `${template.profile} r${ready.number}` : `${template.profile} (not built yet)`);
  }
  if (template.vcpus !== undefined) parts.push(`${template.vcpus} vCPU`);
  if (template.memory_mib !== undefined) parts.push(`${mib(template.memory_mib)} memory`);
  if (template.disk_gib !== undefined) parts.push(`${template.disk_gib} GiB disk`);
  return parts.join(" · ");
}

/** The `default` template, as a form: what `boxfacectl create NAME` and this page use. */
export function DefaultsForm({
  home,
  saved,
  done,
}: {
  home: Home;
  saved: TemplateView | undefined;
  done: (changed: boolean) => void;
}) {
  const action = useAction();
  const { images, histories, capabilities } = home;
  const limits = capabilities.limits;
  const aliases = images.flatMap((image) => image.aliases);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const profile = String(form.get("profile"));
    const template: Omit<TemplateView, "name"> = {
      image: String(form.get("image")),
      profile: profile === "" ? null : profile,
      vcpus: Number(form.get("vcpus")),
      memory_mib: Math.round(Number(form.get("memory")) * 1024),
      disk_gib: Number(form.get("disk_gib")),
    };
    if (await action.run(() => api.saveTemplate(DEFAULT, template))) done(true);
  };

  return (
    <form className="stack wide" onSubmit={(event) => void submit(event)}>
      <div className="label">New environments get</div>
      <div className="row">
        <label>
          System
          <select name="image" defaultValue={saved?.image ?? (aliases.includes("main") ? "main" : "")} required>
            <option value="" disabled>
              Choose one
            </option>
            {aliases.map((alias) => (
              <option key={alias} value={alias}>
                {alias}
              </option>
            ))}
          </select>
        </label>
        <label>
          Tools
          <select name="profile" defaultValue={saved?.profile ?? ""}>
            <option value="">No profile</option>
            {histories.map((history) => (
              <option key={history.name} value={history.name}>
                {history.name}
                {latestReady(history) ? "" : " (not built yet)"}
              </option>
            ))}
          </select>
        </label>
      </div>
      <div className="row">
        <label>
          vCPUs
          <input name="vcpus" type="number" min={1} max={limits.vcpus} defaultValue={saved?.vcpus} required placeholder={limits.vcpus ? `up to ${limits.vcpus}` : undefined} />
        </label>
        <label>
          Memory, GiB
          <input
            name="memory"
            type="number"
            min={0.25}
            step={0.25}
            max={limits.memory_mib && limits.memory_mib / 1024}
            defaultValue={saved?.memory_mib && saved.memory_mib / 1024}
            required
            placeholder={limits.memory_mib ? `up to ${limits.memory_mib / 1024}` : undefined}
          />
        </label>
        <label>
          Disk, GiB
          <input name="disk_gib" type="number" min={1} max={limits.disk_gib} defaultValue={saved?.disk_gib} required placeholder={limits.disk_gib ? `up to ${limits.disk_gib}` : undefined} />
        </label>
      </div>
      <p className="hint">
        An alias such as <code>main</code> follows the image it points at. Environments made already keep what they
        have.
      </p>
      <Say said={action.said} />
      <div className="buttons">
        <button className="primary" disabled={action.busy}>
          Save the defaults
        </button>
        <button type="button" onClick={() => done(false)}>
          Cancel
        </button>
      </div>
    </form>
  );
}

/** A new environment: a name, the defaults in a line, and changing them for this one only. */
function Create({ home, done, reload }: { home: Home; done: () => void; reload: () => void }) {
  const operations = useOperations();
  const action = useAction();
  const [changing, setChanging] = useState(false);
  const saved = defaults(home.templates);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const body: CreateEnvironment = { name: String(form.get("name")) };
    if (changing) {
      const profile = String(form.get("profile") ?? "");
      if (profile === "-") body.profile = null;
      else if (profile !== "") body.profile = profile;
      const memory = String(form.get("memory") ?? "");
      if (memory !== "") body.memory_mib = Math.round(Number(memory) * 1024);
      for (const key of ["vcpus", "disk_gib"] as const) {
        const value = String(form.get(key) ?? "");
        if (value !== "") body[key] = Number(value);
      }
    }
    action.clear();
    const result = await operations.start(() => api.create(body), reload);
    if (result.ok) done();
    else if (result.error) action.fail(result.error);
  };

  const ready = home.histories.filter((h) => latestReady(h));
  return (
    <form className="card stack wide" onSubmit={(event) => void submit(event)} autoComplete="off">
      <h2>New environment</h2>
      <div className="inline-form">
        <input
          name="name"
          required
          pattern="[a-z][a-z0-9\-]*"
          maxLength={63}
          placeholder="name, such as dev"
          aria-label="Name"
          spellCheck={false}
          className="mono"
        />
        <button className="primary" disabled={!saved}>
          Create
        </button>
        <button type="button" onClick={done}>
          Cancel
        </button>
      </div>
      <p className="muted">
        {saved ? <>It gets {gets(saved, home)}. </> : <>Save the defaults below first. </>}
        {saved && !changing && (
          <button type="button" className="link" onClick={() => setChanging(true)}>
            Change for this one
          </button>
        )}
      </p>
      {changing && (
        <div className="row">
          <label>
            Tools
            <select name="profile" defaultValue="">
              <option value="">As the defaults</option>
              <option value="-">No profile</option>
              {ready.map((h) => (
                <option key={h.name}>{h.name}</option>
              ))}
            </select>
          </label>
          <label>
            vCPUs
            <input name="vcpus" type="number" min={1} placeholder={String(saved?.vcpus ?? "")} />
          </label>
          <label>
            Memory, GiB
            <input name="memory" type="number" min={0.25} step={0.25} placeholder={saved?.memory_mib ? String(saved.memory_mib / 1024) : ""} />
          </label>
          <label>
            Disk, GiB
            <input name="disk_gib" type="number" min={1} placeholder={String(saved?.disk_gib ?? "")} />
          </label>
        </div>
      )}
      <Say said={action.said} />
    </form>
  );
}
