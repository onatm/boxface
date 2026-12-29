import { useEffect, useState } from "react";
import { Link, useNavigate } from "react-router";

import { api } from "../api";
import { changes, defaults, latestReady, packagesOf, profileOf } from "../describe";
import { FromTerminal, Pending, Say, day, useAction } from "../ui";
import { useLoad } from "../useLoad";
import { Editor, buildWords } from "./Profile";

async function load() {
  const [profiles, templates, environments] = await Promise.all([
    api.profiles(),
    api.templates(),
    api.environments(),
  ]);
  const histories = await Promise.all(profiles.map((profile) => api.profile(profile.name)));
  return { histories, templates, environments };
}

/** The caller's profiles: which one new environments get, then each one's tools, build and users. */
export function Profiles() {
  const [loaded, reload] = useLoad(load);
  const navigate = useNavigate();
  const [creating, setCreating] = useState(false);

  const building =
    loaded.state === "loaded" &&
    loaded.value.histories.some((h) => ["pending", "building"].includes(h.revisions[0]?.build.state ?? ""));
  useEffect(() => {
    if (!building) return;
    const timer = setInterval(reload, 3000);
    return () => clearInterval(timer);
  }, [building, reload]);

  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const { histories, templates, environments } = loaded.value;
  const given = defaults(templates)?.profile;

  return (
    <>
      <div className="line">
        <div className="col tight grow">
          <h1>{histories.length === 0 ? "No profiles yet" : `New environments get ${given ?? "no tools"}`}</h1>
          <p className="lead">A profile is a set of tools and dotfiles, built once and used by any environment.</p>
        </div>
        {!creating && (
          <button className="primary" onClick={() => setCreating(true)}>
            New profile
          </button>
        )}
      </div>
      {creating && (
        <Editor saved={(name) => navigate(`/profiles/${encodeURIComponent(name)}`)} cancel={() => setCreating(false)} />
      )}
      {histories.length > 0 && (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">Profile</th>
                <th scope="col">Tools</th>
                <th scope="col">Latest</th>
                <th scope="col">Used by</th>
              </tr>
            </thead>
            <tbody>
              {histories.map((history) => {
                const [latest, previous] = history.revisions;
                const ready = latestReady(history);
                const users = environments.filter((e) => profileOf(e.profile, [history])?.revision);
                const packages = latest ? packagesOf(latest.spec) : null;
                return (
                  <tr key={history.name}>
                    <th scope="row">
                      <Link className="mono" to={`/profiles/${encodeURIComponent(history.name)}`}>
                        {history.name}
                      </Link>
                    </th>
                    <td>
                      <span className="mono small">{packages ? packages.join(" ") : "A Home Manager module"}</span>
                      {latest?.spec.dotfiles && <p className="small muted">and dotfiles</p>}
                    </td>
                    <td>
                      {latest && (
                        <>
                          <span className={latest.build.state === "failed" ? "bad" : undefined}>
                            Revision {latest.number}, {buildWords(latest.build).toLowerCase()}
                          </span>
                          <p className="small muted">
                            {changes(previous?.spec, latest.spec) || "Rebuilt"} · {day(latest.created_at)}
                          </p>
                          {ready && ready.number !== latest.number && (
                            <p className="small muted">Revision {ready.number} still works</p>
                          )}
                        </>
                      )}
                    </td>
                    <td>
                      {given === history.name && "New environments"}
                      {users.length === 0 && given !== history.name && <span className="muted">Nobody</span>}
                      {users.map((e) => (
                        <p key={e.id} className="small muted">
                          <Link to={`/environments/${encodeURIComponent(e.name)}`}>{e.name}</Link>, on{" "}
                          {profileOf(e.profile, [history])?.revision?.number}
                        </p>
                      ))}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      <BuildCache />
      <FromTerminal
        commands={[
          { what: "List your profiles", parts: ["boxfacectl profile list"] },
          {
            what: "Save and build one",
            parts: [
              "boxfacectl profile save ",
              { field: "Profile", hint: "tools" },
              " --package ",
              { field: "Package", hint: "git" },
            ],
          },
        ]}
      />
    </>
  );
}

/** The caller's build cache, which makes the next build quicker, and clearing it. */
function BuildCache() {
  const action = useAction();
  return (
    <div className="line">
      <div className="grow">
        <p className="small muted">
          Builds keep what they download, so the next one is quicker. Clearing it frees the space, once none of your
          builds runs.
        </p>
        <Say said={action.said} />
      </div>
      <button disabled={action.busy} onClick={() => void action.run(api.clearBuildCache, "Cleared your build cache.")}>
        Clear build cache
      </button>
    </div>
  );
}
