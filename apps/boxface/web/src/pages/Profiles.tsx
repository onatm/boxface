import { type FormEvent, useEffect, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";

import { type BuildView, type ProfileSpec, type RevisionView, type TemplateView, api } from "../api";
import { Badge, Command, Pending, useAct, when } from "../ui";
import { useLoad } from "../useLoad";

/** A build's state in a few words, as a badge. */
export function BuildBadge({ build }: { build: BuildView }) {
  switch (build.state) {
    case "ready":
      return <Badge kind="ok">ready, {build.closure_mib} MiB</Badge>;
    case "failed":
      return <Badge kind="warn">failed</Badge>;
    case "pending":
      return <Badge>{build.waiting ? "waiting" : "pending"}</Badge>;
    default:
      return <Badge>{build.state}</Badge>;
  }
}

function home(spec: ProfileSpec): string {
  return "packages" in spec.home ? spec.home.packages.join(" ") : "a Home Manager module";
}

/** Sets the default template's profile, keeping what else it says. */
async function putInTemplate(name: string, templates: TemplateView[]) {
  const { name: _, ...rest } = templates.find((t) => t.name === "default") ?? { name: "default" };
  await api.saveTemplate("default", { ...rest, profile: name });
}

async function loadList() {
  const [profiles, templates] = await Promise.all([api.profiles(), api.templates()]);
  return { profiles, templates };
}

/** The caller's profiles, each with its latest revision's build. */
export function Profiles() {
  const [loaded, reload] = useLoad(loadList);
  const act = useAct();
  const [creating, setCreating] = useState(false);
  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const { profiles, templates } = loaded.value;
  const inTemplate = templates.find((t) => t.name === "default")?.profile;

  return (
    <>
      <h1>Profiles</h1>
      <p className="lead">
        A profile is the tools and dotfiles an environment's home gets, built with Nix into a drive mounted at{" "}
        <code>/nix</code>. Images carry no tools: add the ones you use here, such as coding agents.
      </p>
      {!creating && (
        <button className="primary" onClick={() => setCreating(true)}>
          New profile
        </button>
      )}
      {creating && <Editor cancel={() => setCreating(false)} />}
      {profiles.length === 0 && !creating && <p className="muted">None yet.</p>}
      {profiles.map((profile) => (
        <article key={profile.name} className="card environment">
          <div className="environment-head">
            <h2>
              <Link to={`/profiles/${encodeURIComponent(profile.name)}`}>{profile.name}</Link>
            </h2>
            <BuildBadge build={profile.latest.build} />
            {inTemplate === profile.name && <Badge kind="main">in the template</Badge>}
            <span className="actions">
              {inTemplate !== profile.name && (
                <button
                  onClick={() =>
                    void act(() => putInTemplate(profile.name, templates), `The default template now uses ${profile.name}.`).then(
                      (ok) => ok && reload(),
                    )
                  }
                >
                  Use in template
                </button>
              )}
            </span>
          </div>
          <p className="muted">
            r{profile.latest.number} · {home(profile.latest.spec)}
            {profile.latest.spec.unfree === "allowed" && " · unfree allowed"}
            {profile.latest.spec.dotfiles && ` · dotfiles from ${profile.latest.spec.dotfiles.repository}`}
          </p>
        </article>
      ))}
    </>
  );
}

const SUGGESTED = ["git", "gh", "ripgrep", "fd", "jq", "tmux", "neovim", "nodejs", "python3", "go", "rustup", "claude-code", "codex", "opencode"];

/** Makes a profile, or a new revision of one, and goes to its page to follow the build. */
function Editor({ name, spec, cancel }: { name?: string; spec?: ProfileSpec; cancel: () => void }) {
  const navigate = useNavigate();
  const act = useAct();
  const [tab, setTab] = useState<"packages" | "module">(spec && "module" in spec.home ? "module" : "packages");
  const [packages, setPackages] = useState(spec && "packages" in spec.home ? spec.home.packages.join("\n") : "");
  const listed = packages.split(/\s+/).filter((p) => p !== "");

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const profile = name ?? String(form.get("name"));
    const saving: ProfileSpec = {
      home: tab === "packages" ? { packages: listed } : { module: String(form.get("module")) },
      unfree: form.get("unfree") === "on" ? "allowed" : "refused",
    };
    const repository = String(form.get("repository") ?? "").trim();
    if (repository !== "") {
      const reference = String(form.get("reference") ?? "").trim();
      saving.dotfiles = reference === "" ? { repository } : { repository, reference };
    }
    const ok = await act(() => api.saveProfile(profile, saving), `Saved ${profile}; its drive builds now.`);
    if (ok) {
      cancel();
      navigate(`/profiles/${encodeURIComponent(profile)}`);
    }
  };

  return (
    <form className="card stack wide" onSubmit={(event) => void submit(event)} autoComplete="off">
      <h2>{name ? `A new revision of ${name}` : "New profile"}</h2>
      {!name && (
        <label>
          Name
          <input name="name" required spellCheck={false} placeholder="agents" />
        </label>
      )}
      <div className="tabs" role="tablist">
        <button type="button" role="tab" aria-selected={tab === "packages"} onClick={() => setTab("packages")}>
          Packages
        </button>
        <button type="button" role="tab" aria-selected={tab === "module"} onClick={() => setTab("module")}>
          Home Manager module
        </button>
      </div>
      {tab === "packages" ? (
        <>
          <label>
            nixpkgs attributes, one per line or separated by spaces
            <textarea
              name="packages"
              value={packages}
              onChange={(event) => setPackages(event.target.value)}
              spellCheck={false}
              placeholder={"ripgrep\npython3Packages.requests"}
              required
            />
          </label>
          <div className="chips" aria-label="Add a package">
            {SUGGESTED.filter((p) => !listed.includes(p)).map((p) => (
              <button
                key={p}
                type="button"
                className="chip"
                onClick={() => setPackages((text) => (text.trim() === "" ? p : `${text.trimEnd()}\n${p}`))}
              >
                + {p}
              </button>
            ))}
          </div>
          <p className="hint">
            Agents such as <code>claude-code</code> and <code>codex</code> are unfree: allow unfree packages below.
          </p>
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
            defaultValue={spec && "module" in spec.home ? spec.home.module : "{ pkgs, ... }: {\n  home.packages = [ pkgs.ripgrep ];\n}\n"}
          />
        </label>
      )}
      <label className="inline">
        <input type="checkbox" name="unfree" defaultChecked={spec?.unfree === "allowed"} /> Allow unfree packages
      </label>
      <div className="row">
        <label>
          Dotfiles repository (public), optional
          <input
            name="repository"
            spellCheck={false}
            placeholder="https://github.com/you/dotfiles"
            defaultValue={spec?.dotfiles?.repository ?? ""}
          />
        </label>
        <label>
          Branch, tag or commit
          <input name="reference" spellCheck={false} placeholder="its default branch" defaultValue={spec?.dotfiles?.reference ?? ""} />
        </label>
      </div>
      <div className="buttons">
        <button className="primary">Save and build</button>
        <button type="button" onClick={cancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}

async function loadOne(name: string) {
  const [history, templates] = await Promise.all([api.profile(name), api.templates()]);
  return { history, templates };
}

const BUILDING = new Set(["pending", "building"]);

/** One profile: its revisions, newest first, each with its build; a new revision; removing it. */
export function Profile() {
  const name = useParams().name ?? "";
  const navigate = useNavigate();
  const [loaded, reload] = useLoad(() => loadOne(name));
  const act = useAct();
  const [editing, setEditing] = useState(false);
  const [removing, setRemoving] = useState(false);

  const building = loaded.state === "loaded" && loaded.value.history.revisions.some((r) => BUILDING.has(r.build.state));
  useEffect(() => {
    if (!building) return;
    const timer = setInterval(reload, 3000);
    return () => clearInterval(timer);
  }, [building, reload]);

  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const { history, templates } = loaded.value;
  const latest = history.revisions[0];
  const inTemplate = templates.find((t) => t.name === "default")?.profile === name;

  return (
    <>
      <p>
        <Link to="/profiles">Profiles</Link>
      </p>
      <h1>{name}</h1>
      <p className="lead">
        Made {when(history.created_at)}. A new environment gets its latest ready revision; one made already keeps its
        own.
      </p>
      <div className="buttons">
        {!editing && (
          <button className="primary" onClick={() => setEditing(true)}>
            Change it…
          </button>
        )}
        {!inTemplate && (
          <button
            onClick={() =>
              void act(() => putInTemplate(name, templates), `The default template now uses ${name}.`).then(
                (ok) => ok && reload(),
              )
            }
          >
            Use in template
          </button>
        )}
        {!removing ? (
          <button className="danger" onClick={() => setRemoving(true)}>
            Remove…
          </button>
        ) : (
          <>
            <button
              className="danger"
              onClick={() =>
                void act(() => api.removeProfile(name), `Removed ${name}.`).then((ok) => {
                  setRemoving(false);
                  if (ok) navigate("/profiles");
                })
              }
            >
              Remove {name} and its revisions
            </button>
            <button onClick={() => setRemoving(false)}>Cancel</button>
          </>
        )}
      </div>
      {editing && latest && <Editor name={name} spec={latest.spec} cancel={() => setEditing(false)} />}
      {!inTemplate && (
        <div className="hint">
          Or for one environment, leaving the template as it is:
          <Command text={`boxfacectl create dev --profile ${name}`} />
        </div>
      )}
      <h2>Revisions</h2>
      <div className="card">
        {history.revisions.map((revision, i) => (
          <Revision key={revision.number} revision={revision} open={i === 0} />
        ))}
      </div>
    </>
  );
}

function Revision({ revision, open }: { revision: RevisionView; open: boolean }) {
  const { build, spec } = revision;
  const log = build.state === "ready" || build.state === "failed" ? build.log_tail : null;
  const commit = build.state === "ready" || build.state === "failed" ? build.dotfiles_commit : null;
  return (
    <details className="revision" open={open}>
      <summary>
        r{revision.number} <BuildBadge build={build} /> <span className="muted">{when(revision.created_at)}</span>
      </summary>
      <p>
        {"packages" in spec.home ? (
          <>
            Packages: <span className="mono">{spec.home.packages.join(" ")}</span>
          </>
        ) : (
          "A Home Manager module"
        )}
        {spec.unfree === "allowed" ? " · unfree allowed" : ""}
      </p>
      {"module" in spec.home && <pre className="log">{spec.home.module}</pre>}
      {spec.dotfiles && (
        <p>
          Dotfiles: <span className="mono">{spec.dotfiles.repository}</span>
          {spec.dotfiles.reference && <> at {spec.dotfiles.reference}</>}
          {commit && <> ({commit.slice(0, 12)})</>}
        </p>
      )}
      {build.state === "pending" && build.waiting && <p className="hint warn">Waiting: {build.waiting}</p>}
      {(build.state === "pending" || build.state === "building") && (
        <p className="hint">This page follows the build until it ends.</p>
      )}
      {build.state === "failed" && <p className="hint warn">{build.error}</p>}
      {build.state === "pruned" && (
        <p className="hint">Its drive was pruned: a newer revision replaced it, and nothing uses it.</p>
      )}
      {log && <pre className="log">{log}</pre>}
    </details>
  );
}
