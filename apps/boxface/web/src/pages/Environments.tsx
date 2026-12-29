import { type FormEvent, useEffect, useRef, useState } from "react";
import { Link, useLocation, useNavigate, useParams, useSearchParams } from "react-router";

import {
  api,
  type Capabilities,
  type CreateEnvironment,
  type EnvironmentView,
  type TemplateView,
} from "../api";
import { DEFAULT, MOVING, canStart, defaults, latestReady, profileOf, stateOf } from "../describe";
import { Progress, useOperations } from "../operations";
import { CopyCommand, Dot, FromTerminal, Pending, Say, mib, shortImage, useAction } from "../ui";
import { useLoad } from "../useLoad";
import { Environment } from "./Environment";
import { FirstRun } from "./FirstRun";

/** Everything the page reads: each profile's history too, to name the revision behind a drive. */
async function loadHome() {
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
  const { name } = useParams();
  const location = useLocation();
  const creating = operations.of(location.state?.creating);
  const [params] = useSearchParams();
  const filter = params.get("state") ?? "All";
  const [dialog, setDialog] = useState<"create" | "defaults" | null>(null);
  const inspector = useRef<HTMLElement>(null);
  const modal = useRef<HTMLDialogElement>(null);
  const [wide] = useState(() => window.matchMedia("(min-width: 64rem)"));
  const [desktop, setDesktop] = useState(wide.matches);
  useEffect(() => {
    const resize = () => setDesktop(wide.matches);
    wide.addEventListener("change", resize);
    return () => wide.removeEventListener("change", resize);
  }, [wide]);
  useEffect(() => {
    if (dialog) modal.current?.showModal();
  }, [dialog]);

  const ready = loaded.state === "loaded";
  useEffect(() => {
    if (name && ready) {
      inspector.current?.focus({ preventScroll: true });
      inspector.current?.scrollIntoView({ block: "nearest" });
    }
  }, [name, ready]);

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

  if (!name && environments.length === 0 && (!main || !saved)) return <FirstRun home={home} reload={reload} />;

  const visible = environments.filter((e) => filter === "All" || group(e) === filter);
  const selected = name ? environments.find((e) => e.name === name) : desktop ? visible[0] : undefined;
  const search = filter === "All" ? "" : `?state=${encodeURIComponent(filter)}`;
  const close = () => setDialog(null);

  return (
    <>
      <div className="page-head">
        <h1>Environments</h1>
        <button className="primary" onClick={() => setDialog(saved ? "create" : "defaults")}>
          {saved ? "New environment" : "Set creation defaults"}
        </button>
      </div>
      <div className="workspace">
        {(desktop || !name) && (
          <div className="stack">
            <div className="card flush inventory">
              <nav className="filters" aria-label="Filter environments">
                {["All", "Running", "Stopped", "Failed", "In progress"].map((label) => {
                  const count = label === "All" ? environments.length : environments.filter((e) => group(e) === label).length;
                  if (!count && label !== "All" && label !== filter) return null;
                  return (
                    <Link key={label} to={label === "All" ? "/" : `/?state=${label}`} aria-current={filter === label}>
                      {label} {count}
                    </Link>
                  );
                })}
              </nav>
              {visible.length === 0 && (
                <p className="muted">{environments.length ? "No matching environments." : "Create your first environment to get started."}</p>
              )}
              {visible.map((environment) => (
                <Row
                  key={environment.id}
                  environment={environment}
                  home={home}
                  reload={reload}
                  selected={selected === environment}
                  search={search}
                />
              ))}
            </div>
            <div className="page-head allocation">
              <Room environments={environments} capabilities={home.capabilities} />
              <button className="link" onClick={() => setDialog("defaults")}>Creation defaults</button>
            </div>
            <details>
              <summary>CLI reference</summary>
              <FromTerminal commands={["boxfacectl list", "boxfacectl create NAME", "boxfacectl connect NAME"]} />
            </details>
          </div>
        )}
        {(selected || name) && (
          <aside ref={inspector} tabIndex={-1} className="card stack inspector" aria-label="Environment details">
            {!desktop && <Link to={`/${search}`}>← Back to environments</Link>}
            {selected ? (
              <Environment key={selected.id} environment={selected} home={home} reload={reload} />
            ) : creating ? (
              <Progress followed={creating} />
            ) : (
              <p className="muted">You have no environment named {name}, or it was deleted.</p>
            )}
          </aside>
        )}
      </div>
      {dialog && (
        <dialog ref={modal} className="card" onCancel={close} aria-label={dialog === "create" ? "New environment" : "Creation defaults"}>
          {dialog === "create" ? (
            <Create home={home} done={close} reload={reload} />
          ) : (
            <DefaultsForm
              home={home}
              saved={saved}
              done={(changed) => {
                close();
                if (changed) reload();
              }}
            />
          )}
        </dialog>
      )}
    </>
  );
}

function group(environment: EnvironmentView) {
  if (MOVING.has(environment.observed.state)) return "In progress";
  if (stateOf(environment).tone === "bad") return "Failed";
  return environment.observed.state === "running" ? "Running" : "Stopped";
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
    <details open={rows.some(({ used, limit }) => used > (limit ?? 0) * 0.85)}>
      <summary>Allocation{limits.environments !== undefined && ` · ${environments.length} of ${limits.environments} environments`}</summary>
      <div className="room">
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
      </div>
    </details>
  );
}

const round = (n: number) => Math.round(n * 10) / 10;

function Row({ environment, home, reload, selected, search }: {
  environment: EnvironmentView;
  home: Home;
  reload: () => void;
  selected: boolean;
  search: string;
}) {
  const profile = profileOf(environment.profile, home.histories);
  const navigate = useNavigate();
  const operations = useOperations();
  const action = useAction();
  const { id, name } = environment;
  const followed = operations.of(id);
  const state = stateOf(environment);
  const running = environment.observed.state === "running";
  const busy = followed?.ended === "running" || MOVING.has(environment.observed.state);

  const start = async () => {
    action.clear();
    let began = false;
    const result = await operations.start(async () => {
      const operation = await api.start(id);
      began = true;
      navigate(`/environments/${encodeURIComponent(name)}`);
      return operation;
    }, reload);
    if (!began && result.error) action.fail(result.error);
  };

  return (
    <div className={selected ? "vm selected" : "vm"}>
      <Link className="name" to={`/environments/${encodeURIComponent(name)}${search}`} aria-current={selected}>
        {name}
        <span className="muted small">
          {profile?.name ?? "No profile"} · {environment.vcpus} vCPU · {mib(environment.memory_mib)} RAM
        </span>
      </Link>
      <span className={`state ${state.tone}`}>
        <Dot tone={followed?.ended === "running" ? "moving" : state.tone} />
        {state.title}
      </span>
      {!busy && running && <CopyCommand text={`boxfacectl connect ${name}`} label="Copy command" />}
      {!busy && canStart(environment) && (
        <button onClick={() => void start()}>
          {state.tone === "bad" ? "Retry" : "Start"}
        </button>
      )}
      {followed && !selected && <Progress followed={followed} />}
      <Say said={action.said} />
    </div>
  );
}

/** A template in a sentence: image, profile with the revision it gives now, and sizes. */
function gets(template: TemplateView, home: Pick<Home, "images" | "histories">): string {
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
function DefaultsForm({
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
      <h2>Creation defaults</h2>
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
  const navigate = useNavigate();
  const [submitting, setSubmitting] = useState(false);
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
    setSubmitting(true);
    const result = await operations.start(async () => {
      const operation = await api.create(body);
      done();
      navigate(`/environments/${encodeURIComponent(body.name)}`, { state: { creating: operation.environment } });
      return operation;
    }, reload);
    if (result.error) {
      setSubmitting(false);
      action.fail(result.error);
    }
  };

  const ready = home.histories.filter((h) => latestReady(h));
  return (
    <form className="stack wide" onSubmit={(event) => void submit(event)} autoComplete="off">
      <h2>New environment</h2>
      <label>
        Name
        <input
          autoFocus
          name="name"
          required
          pattern="[a-z][a-z0-9\-]*"
          maxLength={63}
          placeholder="name, such as dev"
          spellCheck={false}
          className="mono"
        />
      </label>
      <p className="muted">
        {saved ? <>It gets {gets(saved, home)}. </> : <>Save the creation defaults first. </>}
        {saved && !changing && (
          <button type="button" className="link" onClick={() => setChanging(true)}>
            Customize this environment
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
      <div className="buttons">
        <button className="primary" disabled={!saved || submitting}>Create and start</button>
        <button type="button" onClick={done}>Cancel</button>
      </div>
      <Say said={action.said} />
    </form>
  );
}
