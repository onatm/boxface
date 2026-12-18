import { type FormEvent, useState } from "react";

import { api, type ImageView } from "../api";
import { useCaller } from "../Layout";
import { Badge, Pending, bytes, shortImage, useAct, when } from "../ui";
import { useLoad } from "../useLoad";

async function load(admin: boolean) {
  const [images, staged] = await Promise.all([api.images(), admin ? api.staged() : Promise.resolve([])]);
  return { images, staged };
}

/** The host's images, the aliases that name them, and the images staged to import. Changing them is the admin's. */
export function Images() {
  const admin = useCaller().authority === "admin";
  const [loaded, reload] = useLoad(() => load(admin));
  const act = useAct();
  const [importing, setImporting] = useState<string | null>(null);
  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const { images, staged } = loaded.value;
  const hasMain = images.some((image) => image.aliases.includes("main"));

  const importStaged = async (event: FormEvent<HTMLFormElement>, source: string) => {
    event.preventDefault();
    const pointMain = new FormData(event.currentTarget).get("main") === "on";
    setImporting(source);
    const done = await act(async () => {
      const image = await api.importImage(source);
      if (pointMain) await api.pointAlias("main", image.id);
    }, pointMain ? `Imported ${source}, and pointed main at it.` : `Imported ${source}.`);
    setImporting(null);
    if (done) reload();
  };

  return (
    <>
      <h1>Images</h1>
      <p className="lead">
        A base image is the system an environment boots: Debian, Docker and the guest agent, and no tools, which come
        from profiles. Templates name one by an alias, such as <code>main</code>, which follows the image it points at.
      </p>
      {admin && (
        <>
          <h2>Staged to import</h2>
          {staged.length === 0 ? (
            <p className="muted">
              None. Build one on the host with <code>images/profile-images.sh</code> and copy it into the worker's
              imports directory.
            </p>
          ) : (
            staged.map((s) => (
              <form key={s.source} className="card inline-form" onSubmit={(event) => void importStaged(event, s.source)}>
                <span className="mono">{s.source}</span>
                <span className="muted">{bytes(s.bytes)}</span>
                <label className="inline">
                  <input type="checkbox" name="main" defaultChecked={!hasMain} /> Point main at it
                </label>
                <button className="primary" disabled={importing !== null}>
                  {importing === s.source ? "Importing…" : "Import"}
                </button>
              </form>
            ))
          )}
        </>
      )}
      <h2>On the host</h2>
      {images.length === 0 && <p className="muted">None yet.</p>}
      {images.length > 0 && (
        <div className="card table-wrap">
          <table>
            <thead>
              <tr>
                <th>Image</th>
                <th>Aliases</th>
                <th className="optional">Imported</th>
                {admin && <th />}
              </tr>
            </thead>
            <tbody>
              {images.map((image) => (
                <Row key={image.id} image={image} admin={admin} act={act} reload={reload} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      {admin && images.length > 0 && <Alias images={images} act={act} reload={reload} />}
    </>
  );
}

type Act = ReturnType<typeof useAct>;

function Row({ image, admin, act, reload }: { image: ImageView; admin: boolean; act: Act; reload: () => void }) {
  const [removing, setRemoving] = useState(false);
  const main = image.aliases.includes("main");
  return (
    <tr>
      <td className="mono" title={image.id}>
        {shortImage(image.id)}
      </td>
      <td>
        {image.aliases.length === 0 && <span className="muted">none</span>}
        {image.aliases.map((alias) => (
          <Badge key={alias} {...(alias === "main" ? { kind: "main" as const } : {})}>
            {alias}
          </Badge>
        ))}
      </td>
      <td className="optional muted">{when(image.created_at)}</td>
      {admin && (
        <td className="actions">
          {!main && (
            <button
              onClick={() =>
                void act(() => api.pointAlias("main", image.id), `Pointed main at ${shortImage(image.id)}.`).then(
                  (ok) => ok && reload(),
                )
              }
            >
              Point main here
            </button>
          )}{" "}
          {removing ? (
            <>
              <button
                className="danger"
                onClick={() =>
                  void act(() => api.removeImage(image.id), `Removed ${shortImage(image.id)}.`).then((ok) => {
                    setRemoving(false);
                    if (ok) reload();
                  })
                }
              >
                Remove it
              </button>{" "}
              <button onClick={() => setRemoving(false)}>Cancel</button>
            </>
          ) : (
            <button className="danger" onClick={() => setRemoving(true)}>
              Remove…
            </button>
          )}
        </td>
      )}
    </tr>
  );
}

/** Points any alias at an image: made if it is new, moved if not. */
function Alias({ images, act, reload }: { images: ImageView[]; act: Act; reload: () => void }) {
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const name = String(form.get("alias"));
    const image = String(form.get("image"));
    if (await act(() => api.pointAlias(name, image), `Pointed ${name} at ${shortImage(image)}.`)) reload();
  };
  return (
    <>
      <h2>Aliases</h2>
      <form className="card inline-form" onSubmit={(event) => void submit(event)}>
        <input name="alias" required placeholder="alias, such as next" spellCheck={false} aria-label="Alias" />
        <select name="image" aria-label="Image" required defaultValue="">
          <option value="" disabled>
            Image
          </option>
          {images.map((image) => (
            <option key={image.id} value={image.id}>
              {shortImage(image.id)}
              {image.aliases.length > 0 ? ` (${image.aliases.join(", ")})` : ""}
            </option>
          ))}
        </select>
        <button>Point it</button>
      </form>
    </>
  );
}
