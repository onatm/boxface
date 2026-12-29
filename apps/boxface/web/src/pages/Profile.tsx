import { type FormEvent, useEffect, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";

import { type BuildView, type ProfileSpec, type RevisionView, api } from "../api";
import { DEFAULT, changes, defaults, latestReady, packagesOf, profileOf } from "../describe";
import { Dialog, FromTerminal, Pending, Say, Segments, ago, bytes, day, useAction } from "../ui";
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
export const UNFREE = new Set(["claude-code", "codex"]);

const BUILDING = new Set(["pending", "building"]);

/** A build's state in a word. */
export function buildWords(build: BuildView): string {
  switch (build.state) {
    case "ready":
      return "Ready";
    case "failed":
      return "Failed";
    case "pending":
      return build.waiting ? "Waiting" : "Queued";
    case "building":
      return "Building";
    case "pruned":
      return "Pruned";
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

/** One profile: how its latest build stands, its tools to change, and its revisions with who has each. */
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

  const inProgress = latest !== undefined && BUILDING.has(latest.build.state);
  const gets = inDefaults
    ? ready
      ? `New environments get revision ${ready.number}${inProgress ? " until it is done" : ""}.`
      : "New environments get it once a revision builds."
    : "New environments don't get it.";
  return (
    <>
      <div className="line">
        <div className="col tight grow">
          <Link className="small" to="/profiles">
            Profiles
          </Link>
          <h1 className="name">
            <span className="mono">{name}</span>{" "}
            {latest === undefined
              ? "has no revisions"
              : inProgress
                ? `is building revision ${latest.number}`
                : latest.build.state === "failed"
                  ? `failed to build revision ${latest.number}`
                  : `is ready, at revision ${latest.number}`}
          </h1>
          <p className="muted">
            {gets}
            {latest?.build.state === "ready" && ` ${bytes(latest.build.closure_mib * 1024 ** 2)}.`}
          </p>
        </div>
        {!inDefaults && (
          <button onClick={() => void action.run(() => putInDefaults(name)).then((ok) => ok && reload())}>
            Use for new environments
          </button>
        )}
      </div>
      <Say said={action.said} />

      {latest && inProgress && (
        <section className="col tight">
          <p>
            {latest.build.state === "building" ? `Building for ${ago(latest.created_at)}` : buildWords(latest.build)}:{" "}
            <span className="mono small">{changes(previous?.spec, latest.spec) || "a rebuild"}</span>
          </p>
          {latest.build.state === "pending" && latest.build.waiting && <p className="warn">{latest.build.waiting}</p>}
          <p className="small muted">You can leave this page. The build goes on, and Profiles shows when it ends.</p>
        </section>
      )}
      {latest?.build.state === "failed" && (
        <section className="col tight">
          <p className="said error">{latest.build.error}</p>
          <pre className="log">{latest.build.log_tail}</pre>
          <p className="small muted">Change the tools below and save to try again.</p>
        </section>
      )}

      {latest && inProgress && (
        <details>
          <summary>Change it again</summary>
          <Editor key={latest.number} name={name} latest={latest} saved={reload} />
        </details>
      )}
      {latest && !inProgress && <Editor key={latest.number} name={name} latest={latest} saved={reload} />}

      <section className="col">
        <h2>Revisions</h2>
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">Revision</th>
                <th scope="col">Change</th>
                <th scope="col">Build</th>
                <th scope="col">Used by</th>
              </tr>
            </thead>
            <tbody>
              {history.revisions.map((revision, i) => (
                <tr key={revision.number}>
                  <th scope="row" className="mono">
                    {revision.number}
                  </th>
                  <td>
                    <Revision revision={revision} before={history.revisions[i + 1]} />
                  </td>
                  <td>
                    <span className={revision.build.state === "failed" ? "bad" : undefined}>{buildWords(revision.build)}</span>
                    <span className="muted"> · {day(revision.created_at)}</span>
                  </td>
                  <td>
                    {inDefaults && ready === revision && <p>New environments</p>}
                    {having
                      .filter(({ of }) => of?.revision === revision)
                      .map(({ environment }) => (
                        <p key={environment.id}>
                          <Link to={`/environments/${encodeURIComponent(environment.name)}`}>{environment.name}</Link>
                        </p>
                      ))}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <p className="small muted">An environment keeps the revision it was made with.</p>
      </section>

      <FromTerminal
        commands={[
          { what: "See its revisions and builds", parts: [`boxfacectl profile show ${name}`] },
          {
            what: "Save and build it with a package",
            parts: [`boxfacectl profile save ${name} --package `, { field: "Package", hint: "jq" }],
          },
        ]}
      />
      <div className="line">
        <p className="small muted grow">Environments made with it keep their tools once it is removed.</p>
        <button className="danger" onClick={() => setRemoving(true)}>
          Remove {name}…
        </button>
      </div>
      {removing && (
        <Dialog label={`Remove ${name}`} close={() => setRemoving(false)}>
          <div className="col loose">
            <h1>Remove {name}?</h1>
            <p>Its revisions go with it. Environments made with it keep their tools.</p>
            <Say said={action.said} />
            <div className="line">
              <button
                className="danger"
                disabled={action.busy}
                onClick={() => void action.run(() => api.removeProfile(name)).then((ok) => ok && navigate("/profiles"))}
              >
                Remove {name}
              </button>
              <button onClick={() => setRemoving(false)}>Cancel</button>
            </div>
          </div>
        </Dialog>
      )}
    </>
  );
}

/** What a revision changed, opening to all it holds and its log. */
function Revision({ revision, before }: { revision: RevisionView; before: RevisionView | undefined }) {
  const { build } = revision;
  const log = build.state === "ready" || build.state === "failed" ? build.log_tail : null;
  const commit = build.state === "ready" || build.state === "failed" ? build.dotfiles_commit : null;
  return (
    <details>
      <summary className="mono small">{changes(before?.spec, revision.spec) || "Rebuilt"}</summary>
      <div className="col tight">
        {build.state === "failed" && <p className="said error">{build.error}</p>}
        {build.state === "pruned" && (
          <p className="small muted">Its drive was pruned: a newer revision replaced it, and nothing uses it.</p>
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
  );
}

/** The packages often added and those listed already, each in or out at a press. */
export function PackageChips({ packages, change }: { packages: string[]; change: (packages: string[]) => void }) {
  // Those listed at first stay shown once pressed out, so a slip is undone in place.
  const [listed] = useState(packages);
  const all = [...new Set([...listed, ...packages, ...SUGGESTED])];
  return (
    <div className="chips" role="group" aria-label="Tools">
      {all.map((name) => {
        const on = packages.includes(name);
        return (
          <button
            key={name}
            type="button"
            aria-pressed={on}
            onClick={() => change(on ? packages.filter((p) => p !== name) : [...packages, name])}
          >
            {name}
          </button>
        );
      })}
    </div>
  );
}

const HOMES = ["Packages", "Home Manager module"] as const;

/**
 * A profile's tools as chips in or out, with a field for the rest of nixpkgs, or a Home Manager
 * module; whether unfree packages may build; dotfiles. Saving makes a new revision, which builds
 * at once.
 */
export function Editor({
  name,
  latest,
  saved,
  cancel,
}: {
  name?: string;
  latest?: RevisionView;
  saved: (name: string) => void;
  cancel?: () => void;
}) {
  const spec = latest?.spec;
  const action = useAction();
  const [home, setHome] = useState<(typeof HOMES)[number]>(spec && "module" in spec.home ? "Home Manager module" : "Packages");
  const [picked, setPicked] = useState<string[]>(spec && "packages" in spec.home ? spec.home.packages : []);
  const [more, setMore] = useState("");
  const [module, setModule] = useState(
    spec && "module" in spec.home ? spec.home.module : "{ pkgs, ... }: {\n  home.packages = [ pkgs.ripgrep ];\n}\n",
  );
  const [unfree, setUnfree] = useState(spec?.unfree === "allowed");
  const [dotfiles, setDotfiles] = useState(spec?.dotfiles !== undefined);
  const [repository, setRepository] = useState(spec?.dotfiles?.repository ?? "");
  const [reference, setReference] = useState(spec?.dotfiles?.reference ?? "");

  const packages = [...new Set([...picked, ...more.split(/\s+/).filter((p) => p !== "")])];
  const next: ProfileSpec = {
    home: home === "Packages" ? { packages } : { module },
    unfree: unfree ? "allowed" : "refused",
  };
  if (dotfiles) {
    next.dotfiles = { repository: repository.trim() };
    if (reference.trim() !== "") next.dotfiles.reference = reference.trim();
  }
  const changed = spec ? changes(spec, next) : "";
  const same = spec !== undefined && changed === "" && JSON.stringify(spec.home) === JSON.stringify(next.home);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (home === "Packages" && packages.length === 0) return action.fail("Pick at least one package.");
    const profile = name ?? String(new FormData(event.currentTarget).get("name"));
    if (await action.run(() => api.saveProfile(profile, next))) saved(profile);
  };

  const unfreeListed = home === "Packages" ? packages.filter((p) => UNFREE.has(p)) : [];
  return (
    <form className="col loose" onSubmit={(event) => void submit(event)} autoComplete="off">
      <div className="line">
        <h2 className="grow">{name ? "Tools" : "New profile"}</h2>
        <Segments label="Made of" options={HOMES} value={home} choose={setHome} />
      </div>
      {!name && (
        <label>
          Name
          <input name="name" required spellCheck={false} placeholder="agents" autoFocus />
        </label>
      )}
      {home === "Packages" ? (
        <>
          <PackageChips packages={picked} change={setPicked} />
          <label>
            Anything else in nixpkgs, the one this host pins
            <input value={more} onChange={(event) => setMore(event.target.value)} placeholder="kubectl terraform" spellCheck={false} />
          </label>
        </>
      ) : (
        <label>
          <span>
            Its packages, the files it makes, such as <code>programs.git</code>, and session variables reach the
            environment; activation scripts don't
          </span>
          <textarea required spellCheck={false} value={module} onChange={(event) => setModule(event.target.value)} />
        </label>
      )}
      <div>
        <label className="choice">
          <input type="checkbox" checked={unfree} onChange={(event) => setUnfree(event.target.checked)} />
          <span>
            Allow unfree packages
            {unfreeListed.length > 0 && (
              <span className={unfree ? "small" : "small warn"}>{unfreeListed.join(" and ")} won't build without this.</span>
            )}
          </span>
        </label>
        <label className="choice">
          <input type="checkbox" checked={dotfiles} onChange={(event) => setDotfiles(event.target.checked)} />
          <span>Dotfiles from a public repository</span>
        </label>
      </div>
      {dotfiles && (
        <div className="fields">
          <label>
            Repository
            <input
              required
              spellCheck={false}
              placeholder="https://github.com/you/dotfiles"
              value={repository}
              onChange={(event) => setRepository(event.target.value)}
            />
          </label>
          <label>
            Branch, tag or commit
            <input spellCheck={false} placeholder="its default branch" value={reference} onChange={(event) => setReference(event.target.value)} />
          </label>
        </div>
      )}
      <Say said={action.said} />
      <div className="line">
        <button className="primary" disabled={action.busy}>
          {!latest ? "Save and build" : same ? "Build again" : `Save and build revision ${latest.number + 1}`}
        </button>
        {cancel && (
          <button type="button" onClick={cancel}>
            Cancel
          </button>
        )}
        {changed && <span className="small muted">{changed}</span>}
      </div>
    </form>
  );
}
