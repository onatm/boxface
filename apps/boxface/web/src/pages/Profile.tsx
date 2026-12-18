import { type FormEvent, useEffect, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";

import { type BuildView, type ProfileSpec, type RevisionView, api } from "../api";
import { DEFAULT, changes, defaults, latestReady, packagesOf, profileOf } from "../describe";
import { Badge, FromTerminal, Pending, Say, ago, day, useAction } from "../ui";
import { useLoad } from "../useLoad";

/** Packages often added, offered as one click each. */
export const SUGGESTED = [
  "git",
  "gh",
  "ripgrep",
  "fd",
  "jq",
  "tmux",
  "neovim",
  "nodejs",
  "python3",
  "go",
  "rustup",
  "claude-code",
  "codex",
  "opencode",
];

/** Packages nixpkgs calls unfree, among those offered. */
const UNFREE = new Set(["claude-code", "codex"]);

const BUILDING = new Set(["pending", "building"]);

/** A build's state in a few words. */
export function BuildState({ build }: { build: BuildView }) {
  switch (build.state) {
    case "ready":
      return <Badge kind="ok">Ready, {build.closure_mib} MiB</Badge>;
    case "failed":
      return <Badge kind="warn">Failed</Badge>;
    case "pending":
      return <Badge>{build.waiting ? "Waiting" : "Queued"}</Badge>;
    case "building":
      return <Badge kind="main">Building</Badge>;
    case "pruned":
      return <Badge>Pruned</Badge>;
  }
}

/** Sets the defaults' profile, keeping what else they say. */
export async function putInDefaults(name: string) {
  const templates = await api.templates();
  const { name: _, ...rest } = defaults(templates) ?? { name: DEFAULT };
  await api.saveTemplate(DEFAULT, { ...rest, profile: name });
}

async function load(name: string) {
  const [history, templates, environments] = await Promise.all([
    api.profile(name),
    api.templates(),
    api.environments(),
  ]);
  return { history, templates, environments };
}

/** One profile: a build in progress, its tools to change, who has which revision, and its revisions. */
export function Profile() {
  const name = useParams().name ?? "";
  const navigate = useNavigate();
  const [loaded, reload] = useLoad(() => load(name));
  const action = useAction();
  const [removing, setRemoving] = useState(false);

  const building = loaded.state === "loaded" && loaded.value.history.revisions.some((r) => BUILDING.has(r.build.state));
  useEffect(() => {
    if (!building) return;
    const timer = setInterval(reload, 3000);
    return () => clearInterval(timer);
  }, [building, reload]);

  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const { history, templates, environments } = loaded.value;
  const [latest, previous] = history.revisions;
  const inDefaults = defaults(templates)?.profile === name;
  const ready = latestReady(history);
  const having = environments
    .map((environment) => ({ environment, of: profileOf(environment.profile, [history]) }))
    .filter(({ of }) => of?.revision);

  return (
    <>
      <p className="crumbs">
        <Link to="/profiles">Profiles</Link> / {name}
      </p>
      <div className="page-head">
        <div>
          <h1>{name}</h1>
          <p className="lead">
            The tools and dotfiles in an environment's home. New environments get the latest revision that built.
          </p>
        </div>
        {inDefaults ? (
          <span className="muted">In the defaults for new environments</span>
        ) : (
          <button onClick={() => void action.run(() => putInDefaults(name)).then((ok) => ok && reload())}>
            Use for new environments
          </button>
        )}
      </div>
      <Say said={action.said} />

      {latest && BUILDING.has(latest.build.state) && (
        <section className="card stack building">
          <div className="title-line">
            <h2>Revision {latest.number} is building</h2>
            <span className="muted">for {ago(latest.created_at)}</span>
            <span className="mono small">{changes(previous?.spec, latest.spec)}</span>
          </div>
          {latest.build.state === "pending" && latest.build.waiting && (
            <p className="said error">Waiting: {latest.build.waiting}</p>
          )}
          <p className="hint">You can leave this page: the build goes on, and Profiles shows when it ends.</p>
        </section>
      )}
      {latest?.build.state === "failed" && (
        <section className="card stack failed">
          <h2>Revision {latest.number} failed to build</h2>
          <p className="said error">{latest.build.error}</p>
          <p className="hint">
            {ready ? `New environments still get revision ${ready.number}. ` : ""}Change the tools below and save to try
            again.
          </p>
          <pre className="log">{latest.build.log_tail}</pre>
        </section>
      )}

      <div className="split">
        {latest && <Editor name={name} spec={latest.spec} saved={reload} />}
        <section className="card stack">
          <h2>Who has which</h2>
          <dl className="facts">
            <dt>New environments</dt>
            <dd>{inDefaults ? (ready ? `r${ready.number}` : "none built yet") : "not in the defaults"}</dd>
            {having.map(({ environment, of }) => (
              <div key={environment.id} className="contents">
                <dt>
                  <Link className="mono" to={`/environments/${encodeURIComponent(environment.name)}`}>
                    {environment.name}
                  </Link>
                </dt>
                <dd className={of?.newer ? "warn" : undefined}>r{of?.revision?.number}</dd>
              </div>
            ))}
          </dl>
          <p className="hint">
            {having.length === 0
              ? "No environment of yours has it."
              : "An environment keeps the revision it was made with."}
          </p>
        </section>
      </div>

      <section className="card stack">
        <h2>Revisions</h2>
        <ul className="revisions">
          {history.revisions.map((revision, i) => (
            <Revision key={revision.number} revision={revision} before={history.revisions[i + 1]} />
          ))}
        </ul>
      </section>

      <div className="buttons">
        {!removing ? (
          <button className="danger" onClick={() => setRemoving(true)}>
            Remove {name}…
          </button>
        ) : (
          <>
            <button
              className="danger"
              onClick={() =>
                void action.run(() => api.removeProfile(name)).then((ok) => (ok ? navigate("/profiles") : setRemoving(false)))
              }
            >
              Remove {name} and its revisions
            </button>
            <button onClick={() => setRemoving(false)}>Cancel</button>
          </>
        )}
      </div>
      {removing && <p className="hint">Environments made with it keep their tools.</p>}
      <FromTerminal commands={[`boxfacectl profile show ${name}`, `boxfacectl profile save ${name} --package NAME`]} />
    </>
  );
}

function Revision({ revision, before }: { revision: RevisionView; before: RevisionView | undefined }) {
  const { build } = revision;
  const log = build.state === "ready" || build.state === "failed" ? build.log_tail : null;
  const commit = build.state === "ready" || build.state === "failed" ? build.dotfiles_commit : null;
  const changed = changes(before?.spec, revision.spec);
  return (
    <li>
      <details>
        <summary>
          <strong>r{revision.number}</strong> <span className="mono small">{changed || "rebuilt"}</span>
          <span className="spacer" />
          <BuildState build={build} /> <span className="muted small">{day(revision.created_at)}</span>
        </summary>
        <div className="stack tight">
          {build.state === "failed" && <p className="said error">{build.error}</p>}
          {build.state === "pruned" && (
            <p className="hint">Its drive was pruned: a newer revision replaced it, and nothing uses it.</p>
          )}
          {packagesOf(revision.spec) ? (
            <p className="mono small">{packagesOf(revision.spec)?.join(" ")}</p>
          ) : (
            "module" in revision.spec.home && <pre className="log">{revision.spec.home.module}</pre>
          )}
          {revision.spec.dotfiles && (
            <p className="small">
              Dotfiles: <span className="mono">{revision.spec.dotfiles.repository}</span>
              {revision.spec.dotfiles.reference && <> at {revision.spec.dotfiles.reference}</>}
              {commit && <> ({commit.slice(0, 12)})</>}
            </p>
          )}
          {log && <pre className="log">{log}</pre>}
        </div>
      </details>
    </li>
  );
}

/**
 * A profile's tools as chips to remove and a field to add to, or a Home Manager module; whether
 * unfree packages may build; dotfiles. Saving makes a new revision, which builds at once.
 */
export function Editor({
  name,
  spec,
  saved,
  cancel,
}: {
  name?: string;
  spec?: ProfileSpec;
  saved: (name: string) => void;
  cancel?: () => void;
}) {
  const action = useAction();
  const [mode, setMode] = useState<"packages" | "module">(spec && "module" in spec.home ? "module" : "packages");
  const [packages, setPackages] = useState<string[]>(spec && "packages" in spec.home ? spec.home.packages : []);
  const [adding, setAdding] = useState("");
  const [unfree, setUnfree] = useState(spec?.unfree === "allowed");
  const [dotfiles, setDotfiles] = useState(spec?.dotfiles !== undefined);

  const add = (text: string) => {
    const more = text.split(/\s+/).filter((p) => p !== "" && !packages.includes(p));
    if (more.length > 0) setPackages((list) => [...list, ...more]);
    setAdding("");
  };

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const profile = name ?? String(form.get("name"));
    const listed = adding.trim() === "" ? packages : [...packages, ...adding.split(/\s+/).filter((p) => p !== "")];
    const saving: ProfileSpec = {
      home: mode === "packages" ? { packages: listed } : { module: String(form.get("module")) },
      unfree: unfree ? "allowed" : "refused",
    };
    const repository = String(form.get("repository") ?? "").trim();
    if (dotfiles && repository !== "") {
      const reference = String(form.get("reference") ?? "").trim();
      saving.dotfiles = reference === "" ? { repository } : { repository, reference };
    }
    if (await action.run(() => api.saveProfile(profile, saving))) {
      setAdding("");
      saved(profile);
    }
  };

  const unfreeListed = packages.filter((p) => UNFREE.has(p));
  return (
    <form className="card stack" onSubmit={(event) => void submit(event)} autoComplete="off">
      <div className="title-line">
        <h2>{name ? "Tools" : "New profile"}</h2>
        <span className="spacer" />
        <button type="button" className="link" onClick={() => setMode(mode === "packages" ? "module" : "packages")}>
          {mode === "packages" ? "Use a Home Manager module instead" : "Use a list of packages instead"}
        </button>
      </div>
      {!name && (
        <label>
          Name
          <input name="name" required spellCheck={false} placeholder="agents" className="mono" />
        </label>
      )}
      {mode === "packages" ? (
        <>
          {packages.length > 0 && (
            <div className="chips">
              {packages.map((p) => (
                <span key={p} className="chip">
                  {p}
                  {UNFREE.has(p) && <span className="warn small"> unfree</span>}
                  <button type="button" aria-label={`Remove ${p}`} onClick={() => setPackages((l) => l.filter((x) => x !== p))}>
                    ×
                  </button>
                </span>
              ))}
            </div>
          )}
          <div className="inline-form">
            <input
              value={adding}
              onChange={(event) => setAdding(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  add(adding);
                }
              }}
              placeholder="A nixpkgs attribute, such as python3 or kubectl"
              aria-label="Add a package"
              spellCheck={false}
            />
            <button type="button" onClick={() => add(adding)}>
              Add
            </button>
          </div>
          <div className="chips">
            <span className="muted small">Often added:</span>
            {SUGGESTED.filter((p) => !packages.includes(p))
              .slice(0, 8)
              .map((p) => (
                <button key={p} type="button" className="chip" onClick={() => add(p)}>
                  + {p}
                </button>
              ))}
          </div>
        </>
      ) : (
        <label>
          A Home Manager module: its packages, the files it makes, such as <code>programs.git</code>, and session
          variables reach the environment; activation scripts don't
          <textarea
            name="module"
            className="code"
            spellCheck={false}
            required
            defaultValue={
              spec && "module" in spec.home ? spec.home.module : "{ pkgs, ... }: {\n  home.packages = [ pkgs.ripgrep ];\n}\n"
            }
          />
        </label>
      )}
      <label className="inline">
        <input type="checkbox" checked={unfree} onChange={(event) => setUnfree(event.target.checked)} /> Allow unfree
        packages
        {unfreeListed.length > 0 && <span className="muted small">, as {unfreeListed.join(" and ")} need</span>}
      </label>
      {!unfree && unfreeListed.length > 0 && (
        <p className="hint warn">{unfreeListed.join(" and ")} won't build unless unfree packages are allowed.</p>
      )}
      <label className="inline">
        <input type="checkbox" checked={dotfiles} onChange={(event) => setDotfiles(event.target.checked)} /> Dotfiles
        from a public repository
      </label>
      {dotfiles && (
        <div className="row">
          <label>
            Repository
            <input
              name="repository"
              spellCheck={false}
              required
              placeholder="https://github.com/you/dotfiles"
              defaultValue={spec?.dotfiles?.repository ?? ""}
            />
          </label>
          <label>
            Branch, tag or commit
            <input name="reference" spellCheck={false} placeholder="its default branch" defaultValue={spec?.dotfiles?.reference ?? ""} />
          </label>
        </div>
      )}
      <Say said={action.said} />
      <div className="buttons">
        <button className="primary" disabled={action.busy || (mode === "packages" && packages.length === 0 && adding.trim() === "")}>
          {name ? "Save as a new revision" : "Save and build"}
        </button>
        {cancel && (
          <button type="button" onClick={cancel}>
            Cancel
          </button>
        )}
      </div>
      <p className="hint">nixpkgs is the one this host pins. A revision builds as soon as it is saved.</p>
    </form>
  );
}
