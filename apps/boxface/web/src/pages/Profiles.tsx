import { useEffect, useState } from "react";
import { Link, useNavigate } from "react-router";

import { api } from "../api";
import { changes, defaults, latestReady, packagesOf, profileOf } from "../describe";
import { FromTerminal, Pending, Say, day, useAction } from "../ui";
import { useLoad } from "../useLoad";
import { BuildState, Editor } from "./Profile";

async function load() {
  const [profiles, templates, environments] = await Promise.all([
    api.profiles(),
    api.templates(),
    api.environments(),
  ]);
  const histories = await Promise.all(profiles.map((profile) => api.profile(profile.name)));
  return { histories, templates, environments };
}

/** The caller's profiles: each one's tools, its latest build, and who has it. */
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
  const inDefaults = defaults(templates)?.profile;

  return (
    <>
      <div className="page-head">
        <div>
          <h1>Profiles</h1>
          <p className="lead">
            Build reusable sets of tools and dotfiles with Nix.
          </p>
        </div>
        {!creating && (
          <button className="primary" onClick={() => setCreating(true)}>
            New profile
          </button>
        )}
      </div>
      {creating && (
        <Editor
          saved={(name) => navigate(`/profiles/${encodeURIComponent(name)}`)}
          cancel={() => setCreating(false)}
        />
      )}
      {histories.length === 0 && !creating && <p className="card empty">No profiles yet.</p>}
      {histories.length > 0 && (
        <div className="card flush table-wrap">
          <table className="list">
            <thead>
              <tr>
                <th scope="col" style={{ width: "20%" }}>
                  Profile
                </th>
                <th scope="col" style={{ width: "40%" }}>
                  Tools
                </th>
                <th scope="col" style={{ width: "20%" }}>
                  Latest
                </th>
                <th scope="col" style={{ width: "20%" }}>
                  Who has it
                </th>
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
                      <Link className="name" to={`/profiles/${encodeURIComponent(history.name)}`}>
                        {history.name}
                      </Link>
                    </th>
                    <td>
                      <div className="mono small">{packages ? packages.join(" ") : "a Home Manager module"}</div>
                      {latest?.spec.dotfiles && <div className="muted small">and dotfiles</div>}
                    </td>
                    <td>
                      {latest && (
                        <>
                          <div>
                            r{latest.number} <BuildState build={latest.build} />
                          </div>
                          <div className="muted small">
                            {changes(previous?.spec, latest.spec) || "rebuilt"} · {day(latest.created_at)}
                          </div>
                          {ready && ready.number !== latest.number && (
                            <div className="muted small">New environments still get r{ready.number}</div>
                          )}
                        </>
                      )}
                    </td>
                    <td>
                      {inDefaults === history.name && <div>New environments</div>}
                      <div className="muted small">
                        {users.length === 0 ? (inDefaults === history.name ? "" : "Nobody") : users.map((e) => (
                          <div key={e.id}>
                            <Link to={`/environments/${encodeURIComponent(e.name)}`}>{e.name}</Link>
                            {" "}· r{profileOf(e.profile, [history])?.revision?.number}
                          </div>
                        ))}
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      <BuildCache />
      <FromTerminal commands={["boxfacectl profile list", "boxfacectl profile save NAME --package NAME"]} />
    </>
  );
}

/** The caller's build cache, which makes the next build quicker, and clearing it. */
function BuildCache() {
  const action = useAction();
  return (
    <section className="card defaults">
      <div>
        <div className="label">Your build cache</div>
        <p className="muted small">
          Builds keep what they downloaded, so the next is quicker. Clearing it frees the space; it can't be cleared
          while one of your builds runs.
        </p>
        <Say said={action.said} />
      </div>
      <button disabled={action.busy} onClick={() => void action.run(api.clearBuildCache, "Cleared your build cache.")}>
        Clear it
      </button>
    </section>
  );
}
