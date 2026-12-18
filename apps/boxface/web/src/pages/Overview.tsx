import { Link } from "react-router";

import { api } from "../api";
import { useCaller } from "../Layout";
import { Command, Pending, bytes } from "../ui";
import { useLoad } from "../useLoad";

/** Everything the overview reads, at once. The host's storage is the admin's alone. */
async function overview(admin: boolean) {
  const [images, templates, profiles, environments, storage] = await Promise.all([
    api.images(),
    api.templates(),
    api.profiles(),
    api.environments(),
    admin ? api.storage() : Promise.resolve(null),
  ]);
  return { images, templates, profiles, environments, storage };
}

/** Until the host is set up, what is left to do; afterwards, how it stands and how to use it. */
export function Overview() {
  const caller = useCaller();
  const admin = caller.authority === "admin";
  const [loaded] = useLoad(() => overview(admin));
  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const { images, templates, profiles, environments, storage } = loaded.value;

  const main = images.some((image) => image.aliases.includes("main"));
  const built = profiles.some((profile) => profile.latest.build.state === "ready");
  const template = templates.find((t) => t.name === "default");
  const steps = [
    {
      done: main,
      title: "A base image, with main pointing at it",
      detail: (
        <>
          Build it on the host with <code>images/profile-images.sh</code>, stage it, then import it on the{" "}
          <Link to="/images">Images</Link> page or with:
          <Command text="boxfacectl image import base --alias main" />
        </>
      ),
    },
    {
      done: built,
      title: "A profile with your tools, built",
      detail: (
        <>
          Images carry no tools: an environment gets its profile's. Save one on the{" "}
          <Link to="/profiles">Profiles</Link> page or with:
          <Command text="boxfacectl profile save tools --package git --package ripgrep" />
        </>
      ),
    },
    {
      done: template !== undefined,
      title: "A default template",
      detail: (
        <>
          What <code>boxfacectl create NAME</code> uses: an image, a profile, and sizes. Save it on the{" "}
          <Link to="/template">Template</Link> page.
        </>
      ),
    },
  ];

  if (steps.some((step) => !step.done)) {
    return (
      <>
        <h1>Set up</h1>
        <p className="lead">What is left before you make your first environment.</p>
        <div className="card">
          <ol className="checklist">
            {steps.map((step) => (
              <li key={step.title}>
                <span className={step.done ? "mark done" : "mark"} aria-hidden="true">
                  {step.done ? "✓" : ""}
                </span>
                <div>
                  <strong>{step.title}</strong>
                  <span className="visually-hidden">{step.done ? " (done)" : " (to do)"}</span>
                  {!step.done && <div className="hint">{step.detail}</div>}
                </div>
              </li>
            ))}
          </ol>
        </div>
      </>
    );
  }

  const counts = new Map<string, number>();
  for (const environment of environments) {
    const state = environment.observed.state;
    counts.set(state, (counts.get(state) ?? 0) + 1);
  }
  return (
    <>
      <h1>Overview</h1>
      <p className="lead">
        {environments.length === 0
          ? "No environments yet."
          : `${environments.length} environment${environments.length === 1 ? "" : "s"}: ${[...counts]
              .map(([state, n]) => `${n} ${state}`)
              .join(", ")}.`}{" "}
        <Link to="/environments">See them</Link>
        {storage && <>. {bytes(storage.free)} of {bytes(storage.total)} free on the host</>}.
      </p>
      <h2>From a terminal</h2>
      <div className="card">
        <p>Make an environment from the default template, and attach to its terminal:</p>
        <Command text="boxfacectl create dev" />
        <Command text="boxfacectl connect dev" />
        <p>Or reach every environment over SSH, for editors and file copies:</p>
        <Command text="boxfacectl ssh-config --user dev > ~/.ssh/boxface" />
      </div>
    </>
  );
}
