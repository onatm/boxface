import { type FormEvent } from "react";
import { Link } from "react-router";

import { api, type TemplateView } from "../api";
import { Pending, shortImage, useAct } from "../ui";
import { useLoad } from "../useLoad";

async function load() {
  const [templates, images, profiles, capabilities] = await Promise.all([
    api.templates(),
    api.images(),
    api.profiles(),
    api.capabilities(),
  ]);
  return { templates, images, profiles, capabilities };
}

/** The `default` template: what `boxfacectl create NAME` uses when it names no other. */
export function Template() {
  const [loaded, reload] = useLoad(load);
  const act = useAct();
  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const { templates, images, profiles, capabilities } = loaded.value;
  const saved = templates.find((t) => t.name === "default");
  const others = templates.filter((t) => t.name !== "default");
  const limits = capabilities.limits;

  // An image is named by an alias, which follows it as it moves, or by its id.
  const aliases = images.flatMap((image) => image.aliases.map((alias) => ({ alias, id: image.id })));

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const template: Omit<TemplateView, "name"> = {};
    const image = String(form.get("image"));
    if (image !== "") template.image = image;
    const profile = String(form.get("profile"));
    template.profile = profile === "" ? null : profile;
    for (const key of ["vcpus", "memory_mib", "disk_gib"] as const) {
      const value = String(form.get(key) ?? "");
      if (value !== "") template[key] = Number(value);
    }
    if (await act(() => api.saveTemplate("default", template), "Saved the default template.")) reload();
  };

  return (
    <>
      <h1>Template</h1>
      <p className="lead">
        What <code>boxfacectl create NAME</code> and the <Link to="/environments">Environments</Link> page use
        when they don't say otherwise. Changing it changes no environment made already.
      </p>
      <form className="card stack" onSubmit={(event) => void submit(event)}>
        <label>
          Image
          <select name="image" defaultValue={saved?.image ?? ""} required>
            <option value="" disabled>
              Choose one
            </option>
            {aliases.map(({ alias, id }) => (
              <option key={alias} value={alias}>
                {alias} (now {shortImage(id)})
              </option>
            ))}
            {images.map((image) => (
              <option key={image.id} value={image.id}>
                {shortImage(image.id)}, fixed
              </option>
            ))}
          </select>
          <span className="hint">An alias, such as main, follows the image it points at.</span>
        </label>
        <label>
          Profile
          <select name="profile" defaultValue={saved?.profile ?? ""}>
            <option value="">None</option>
            {profiles.map((profile) => (
              <option key={profile.name} value={profile.name}>
                {profile.name}
                {profile.latest.build.state === "ready" ? "" : ` (${profile.latest.build.state})`}
              </option>
            ))}
          </select>
          <span className="hint">
            The tools an environment gets. A new environment gets the profile's latest ready revision.
          </span>
        </label>
        <div className="row">
          <label>
            vCPUs
            <input name="vcpus" type="number" min={1} max={limits.vcpus} defaultValue={saved?.vcpus} required />
          </label>
          <label>
            Memory (MiB)
            <input
              name="memory_mib"
              type="number"
              min={1}
              max={limits.memory_mib}
              defaultValue={saved?.memory_mib}
              required
            />
          </label>
          <label>
            Disk (GiB)
            <input name="disk_gib" type="number" min={1} max={limits.disk_gib} defaultValue={saved?.disk_gib} required />
          </label>
        </div>
        {(limits.vcpus ?? limits.memory_mib ?? limits.disk_gib) !== undefined && (
          <p className="hint">
            The host allows at most{" "}
            {[
              limits.vcpus !== undefined && `${limits.vcpus} vCPUs`,
              limits.memory_mib !== undefined && `${limits.memory_mib} MiB of memory`,
              limits.disk_gib !== undefined && `${limits.disk_gib} GiB of disk`,
            ]
              .filter(Boolean)
              .join(", ")}{" "}
            across its environments.
          </p>
        )}
        <div className="buttons">
          <button className="primary">Save</button>
        </div>
      </form>
      {others.length > 0 && (
        <>
          <h2>Other templates</h2>
          <p className="muted">
            {others.map((t) => t.name).join(", ")}: made through the API, and chosen when making an environment.
          </p>
        </>
      )}
    </>
  );
}
