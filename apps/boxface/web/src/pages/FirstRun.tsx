import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { useNavigate } from "react-router";

import { api, type ProfileHistory } from "../api";
import { DEFAULT, defaults, latestReady } from "../describe";
import { isAdmin, useCaller } from "../Layout";
import { useOperations } from "../operations";
import { Command, FromTerminal, Say, bytes, imageLine, useAction } from "../ui";
import { useLoad } from "../useLoad";
import type { Home } from "./Environments";
import { SUGGESTED } from "./Profile";

/**
 * Before the first environment: what it needs, in order, done here. Each step says what it is
 * for; a step that is the admin's says so to anyone else.
 */
export function FirstRun({ home, reload }: { home: Home; reload: () => void }) {
  const admin = isAdmin(useCaller());
  const main = home.images.find((image) => image.aliases.includes("main"));
  const saved = defaults(home.templates);
  const [profile, setProfile] = useState<string | null | undefined>(
    saved ? saved.profile : home.histories[0]?.name,
  );
  const chosen = home.histories.find((h) => h.name === profile);

  // A profile building is followed until it is ready, or fails.
  const building = chosen?.revisions[0] && ["pending", "building"].includes(chosen.revisions[0].build.state);
  useEffect(() => {
    if (!building) return;
    const timer = setInterval(reload, 3000);
    return () => clearInterval(timer);
  }, [building, reload]);

  return (
    <>
      <div>
        <h1>Your first environment</h1>
        <p className="lead">
          Choose a system, tools and resources once. Next time, you only need a name.
        </p>
      </div>
      <ol className="setup">
        <Step number={1} done={main !== undefined} title="A system to boot">
          {main ? (
            <p className="muted">{imageLine(main.id, home.images)}.</p>
          ) : admin ? (
            <Import reload={reload} />
          ) : (
            <p className="muted">The host's admin imports one first. There is nothing to do here until then.</p>
          )}
        </Step>
        <Step number={2} done={chosen ? latestReady(chosen) !== null : profile === null} title="The tools in it">
          <Tools histories={home.histories} profile={profile} choose={setProfile} reload={reload} />
        </Step>
        <Step number={3} done={saved !== undefined} title="Its size, and a name">
          {main && <Finish home={home} profile={profile} chosen={chosen} reload={reload} />}
          {!main && <p className="muted">After the system.</p>}
        </Step>
      </ol>
    </>
  );
}

function Step({ number, done, title, children }: { number: number; done: boolean; title: string; children: ReactNode }) {
  return (
    <li className="setup-step">
      <span className={done ? "mark done" : "mark"} aria-hidden="true">
        {done ? "✓" : number}
      </span>
      <div className="stack">
        <h2>
          {title}
          <span className="visually-hidden">{done ? " (done)" : " (to do)"}</span>
        </h2>
        {children}
      </div>
    </li>
  );
}

/** The images staged on the host, each imported with main pointed at it. */
function Import({ reload }: { reload: () => void }) {
  const [staged] = useLoad(api.staged);
  const action = useAction();
  if (staged.state !== "loaded") return null;
  if (staged.value.length === 0) {
    return (
      <div className="hint">
        None is staged. On the host, build one and copy it into the worker's imports directory, then come back:
        <Command text="images/profile-images.sh" />
      </div>
    );
  }
  return (
    <>
      <p className="muted">Images carry no tools: those come next.</p>
      {staged.value.map((s) => (
        <div key={s.source} className="inline-form">
          <span className="mono">{s.source}</span>
          <span className="muted">{bytes(s.bytes)}</span>
          <button
            className="primary"
            disabled={action.busy}
            onClick={() =>
              void action
                .run(async () => {
                  const image = await api.importImage(s.source);
                  await api.pointAlias("main", image.id);
                })
                .then((ok) => ok && reload())
            }
          >
            {action.busy ? "Importing…" : "Import it as main"}
          </button>
        </div>
      ))}
      <Say said={action.said} />
    </>
  );
}

/** Picks a profile the caller has, or builds one from a few packages; or none. */
function Tools({
  histories,
  profile,
  choose,
  reload,
}: {
  histories: ProfileHistory[];
  profile: string | null | undefined;
  choose: (profile: string | null | undefined) => void;
  reload: () => void;
}) {
  const [picked, setPicked] = useState<string[]>(["git", "gh", "ripgrep"]);
  const [unfree, setUnfree] = useState(false);
  const action = useAction();
  const chosen = histories.find((h) => h.name === profile);

  if (chosen) {
    const latest = chosen.revisions[0];
    const state = latest?.build.state;
    return (
      <>
        <p className="muted">
          <strong>{chosen.name}</strong>:{" "}
          {state === "ready"
            ? "built."
            : state === "failed"
              ? "its build failed. Open it on Profiles to see why."
              : "building, about a minute. You can go on below meanwhile."}
        </p>
        {histories.length > 1 && (
          <select value={chosen.name} onChange={(event) => choose(event.target.value)} aria-label="Profile">
            {histories.map((h) => (
              <option key={h.name}>{h.name}</option>
            ))}
          </select>
        )}
        <button className="link" type="button" onClick={() => choose(null)}>
          No tools for now
        </button>
      </>
    );
  }

  if (profile === null) {
    return (
      <p className="muted">
        None: the system alone.{" "}
        <button className="link" type="button" onClick={() => choose(histories[0]?.name)}>
          Pick some
        </button>
      </p>
    );
  }

  const toggle = (name: string) =>
    setPicked((list) => (list.includes(name) ? list.filter((p) => p !== name) : [...list, name]));
  const build = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const extra = String(new FormData(event.currentTarget).get("more") ?? "")
      .split(/\s+/)
      .filter((p) => p !== "");
    const packages = [...new Set([...picked, ...extra])];
    const ok = await action.run(() =>
      api.saveProfile("tools", { home: { packages }, unfree: unfree ? "allowed" : "refused" }),
    );
    if (ok) {
      choose("tools");
      reload();
    }
  };

  return (
    <form className="stack" onSubmit={(event) => void build(event)}>
      <p className="muted">The system has none. Pick some: they build into a profile, tools, which you can change later.</p>
      <div className="chips">
        {SUGGESTED.map((name) => (
          <label key={name} className={picked.includes(name) ? "chip on" : "chip"}>
            <input type="checkbox" checked={picked.includes(name)} onChange={() => toggle(name)} />
            {name}
          </label>
        ))}
      </div>
      <div className="inline-form">
        <input name="more" placeholder="More nixpkgs attributes, separated by spaces" spellCheck={false} aria-label="More packages" />
        <label className="inline">
          <input type="checkbox" checked={unfree} onChange={(event) => setUnfree(event.target.checked)} /> Allow
          unfree packages
        </label>
      </div>
      {!unfree && picked.some((p) => ["claude-code", "codex"].includes(p)) && (
        <p className="hint warn">claude-code and codex are unfree: allow unfree packages to build them.</p>
      )}
      <Say said={action.said} />
      <div className="buttons">
        <button className="primary" disabled={action.busy || picked.length === 0}>
          Build these tools
        </button>
        <button type="button" onClick={() => choose(null)}>
          No tools for now
        </button>
      </div>
    </form>
  );
}

/** Saves the defaults, sized here, and makes the first environment with them. */
function Finish({
  home,
  profile,
  chosen,
  reload,
}: {
  home: Home;
  profile: string | null | undefined;
  chosen: ProfileHistory | undefined;
  reload: () => void;
}) {
  const operations = useOperations();
  const navigate = useNavigate();
  const action = useAction();
  const saved = defaults(home.templates);
  const limits = home.capabilities.limits;
  const waiting = chosen !== undefined && latestReady(chosen) === null;

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const name = String(form.get("name"));
    const saving = action.run(() =>
      api.saveTemplate(DEFAULT, {
        image: "main",
        profile: profile ?? null,
        vcpus: Number(form.get("vcpus")),
        memory_mib: Math.round(Number(form.get("memory")) * 1024),
        disk_gib: Number(form.get("disk_gib")),
      }),
    );
    if (!(await saving)) return;
    const result = await operations.start(async () => {
      const operation = await api.create({ name });
      navigate(`/environments/${encodeURIComponent(name)}`, { state: { creating: operation.environment } });
      return operation;
    }, reload);
    if (!result.ok && result.error) action.fail(result.error);
  };

  return (
    <form className="stack" onSubmit={(event) => void submit(event)} autoComplete="off">
      <p className="muted">Saved as the defaults every new environment starts from. Boxface picks none for you.</p>
      <div className="row">
        <label>
          vCPUs
          <input name="vcpus" type="number" min={1} max={limits.vcpus} required defaultValue={saved?.vcpus} placeholder={limits.vcpus ? `up to ${limits.vcpus}` : undefined} />
        </label>
        <label>
          Memory, GiB
          <input
            name="memory"
            type="number"
            min={0.25}
            step={0.25}
            max={limits.memory_mib && limits.memory_mib / 1024}
            required
            defaultValue={saved?.memory_mib && saved.memory_mib / 1024}
            placeholder={limits.memory_mib ? `up to ${limits.memory_mib / 1024}` : undefined}
          />
        </label>
        <label>
          Disk, GiB
          <input name="disk_gib" type="number" min={1} max={limits.disk_gib} required defaultValue={saved?.disk_gib} placeholder={limits.disk_gib ? `up to ${limits.disk_gib}` : undefined} />
        </label>
      </div>
      <div className="inline-form">
        <input
          name="name"
          required
          pattern="[a-z][a-z0-9\-]*"
          maxLength={63}
          defaultValue="dev"
          aria-label="Name"
          spellCheck={false}
          className="mono"
        />
        <button className="primary" disabled={waiting || action.busy || profile === undefined}>
          Create and start
        </button>
      </div>
      {waiting && <p className="hint">Create opens once its tools are built.</p>}
      <Say said={action.said} />
      <FromTerminal
        commands={[
          "boxfacectl profile save tools --package git",
          "boxfacectl setup SOURCE main --profile tools --vcpus N --memory-mib N --disk-gib N",
          "boxfacectl create dev",
        ]}
      />
    </form>
  );
}
