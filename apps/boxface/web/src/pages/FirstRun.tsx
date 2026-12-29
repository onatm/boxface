import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { useNavigate } from "react-router";

import { api, type ProfileHistory } from "../api";
import { DEFAULT, defaults, latestReady } from "../describe";
import { type Home, useHome } from "../home";
import { useCaller } from "../Layout";
import { useOperations } from "../operations";
import { Box, Command, FromTerminal, Say, type Tone, bytes, gib, imageLine, isAdmin, useAction } from "../ui";
import { useLoad } from "../useLoad";
import { PackageChips, UNFREE } from "./Profile";

/** Whether there is an environment to make before there is anything to show. */
export function needsSetup(home: Home): boolean {
  const main = home.images.some((image) => image.aliases.includes("main"));
  return home.environments.length === 0 && (!main || defaults(home.templates) === undefined);
}

/**
 * Before the first environment: what it needs, in order, done here. Each step says what it is
 * for; a step that is the admin's says so to anyone else.
 */
export function FirstRun() {
  const { home, reload } = useHome();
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

  const tools = chosen ? latestReady(chosen) !== null : profile === null;
  return (
    <>
      <div className="col tight">
        <h1>Make your first environment</h1>
        <p className="lead">Choose this once. After that, a name is enough.</p>
      </div>
      <ol className="sheet">
        <Step tone={main ? "ok" : "moving"} title="System">
          {main ? (
            <p className="muted">{imageLine(main.id, home.images)}. Ready to boot.</p>
          ) : admin ? (
            <Import reload={reload} />
          ) : (
            <p className="muted">The host's admin imports one first. There is nothing to do here until then.</p>
          )}
        </Step>
        <Step tone={tools ? "ok" : main ? "moving" : "idle"} title="Tools">
          <Tools histories={home.histories} profile={profile} choose={setProfile} reload={reload} />
        </Step>
        <Step tone={main && tools ? "moving" : "idle"} title="Size and name">
          {main && <Finish home={home} profile={profile} chosen={chosen} reload={reload} />}
          {!main && <p className="muted">After the system.</p>}
        </Step>
      </ol>
    </>
  );
}

/** A step: solid once done, half for what to do now, an outline for later. */
function Step({ tone, title, children }: { tone: Tone; title: string; children: ReactNode }) {
  return (
    <li className="step">
      <Box tone={tone} large />
      <div className="col grow">
        <h2>
          {title}
          <span className="visually-hidden">{tone === "ok" ? " (done)" : " (to do)"}</span>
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
      <div className="small muted">
        None is staged. On the host, build one and copy it into the worker's imports directory, then come back:
        <Command text="images/profile-images.sh" />
      </div>
    );
  }
  return (
    <>
            {staged.value.map((s) => (
        <div key={s.source} className="line">
          <span className="grow">
            <span className="mono">{s.source}</span> <span className="muted">{bytes(s.bytes)}</span>
          </span>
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
  const unfreePicked = picked.filter((p) => UNFREE.has(p));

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
        <div>
          <button className="link" type="button" onClick={() => choose(null)}>
            No tools for now
          </button>
        </div>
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

  const build = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const extra = String(new FormData(event.currentTarget).get("more") ?? "")
      .split(/\s+/)
      .filter((p) => p !== "");
    const packages = [...new Set([...picked, ...extra])];
    if (packages.length === 0) return action.fail("Pick at least one, or go on with no tools.");
    const ok = await action.run(() =>
      api.saveProfile("tools", { home: { packages }, unfree: unfree ? "allowed" : "refused" }),
    );
    if (ok) {
      choose("tools");
      reload();
    }
  };

  return (
    <form className="col" onSubmit={(event) => void build(event)} autoComplete="off">
      <PackageChips packages={picked} change={setPicked} />
      <label>
        Anything else in nixpkgs
        <input name="more" placeholder="kubectl terraform" spellCheck={false} />
      </label>
      <label className="choice">
        <input type="checkbox" checked={unfree} onChange={(event) => setUnfree(event.target.checked)} />
        <span>
          Allow unfree packages
          {unfreePicked.length > 0 && (
            <span className={unfree ? "small" : "small warn"}>{unfreePicked.join(" and ")} won't build without this.</span>
          )}
        </span>
      </label>
      <Say said={action.said} />
      <div className="line">
        <button className="primary" disabled={action.busy}>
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
    <form className="col" onSubmit={(event) => void submit(event)} autoComplete="off">
      <div className="fields">
        <label>
          {most("vCPUs", limits.vcpus)}
          <input name="vcpus" type="number" min={1} max={limits.vcpus} required defaultValue={saved?.vcpus} />
        </label>
        <label>
          {most("Memory, GiB", limits.memory_mib && gib(limits.memory_mib))}
          <input
            name="memory"
            type="number"
            min={0.25}
            step={0.25}
            max={limits.memory_mib && gib(limits.memory_mib)}
            required
            defaultValue={saved?.memory_mib && gib(saved.memory_mib)}
          />
        </label>
        <label>
          {most("Disk, GiB", limits.disk_gib)}
          <input name="disk_gib" type="number" min={1} max={limits.disk_gib} required defaultValue={saved?.disk_gib} />
        </label>
        <label>
          Name
          <input name="name" required pattern="[a-z][a-z0-9\-]*" maxLength={63} defaultValue="dev" spellCheck={false} />
        </label>
      </div>
      <p className="small muted">This becomes your default size.</p>
      <div>
        <button className="primary" disabled={waiting || action.busy || profile === undefined}>
          Create and start
        </button>
      </div>
      {waiting && <p className="small muted">You can create it once its tools are built. Fill this in meanwhile.</p>}
      <Say said={action.said} />
      <FromTerminal
        commands={[
          { what: "Build a profile of tools", parts: ["boxfacectl profile save tools --package git"] },
          {
            what: "Import a staged image as main, and save your defaults",
            parts: [
              "boxfacectl setup ",
              { field: "Staged image", hint: "base" },
              " main --profile tools --vcpus ",
              { field: "vCPUs to give", hint: "2" },
              " --memory-mib ",
              { field: "MiB of memory to give", hint: "2048" },
              " --disk-gib ",
              { field: "GiB of disk to give", hint: "10" },
            ],
          },
          { what: "Create an environment", parts: ["boxfacectl create dev"] },
        ]}
      />
    </form>
  );
}

function most(name: string, limit: number | undefined): string {
  return limit === undefined ? name : `${name}, up to ${limit}`;
}
