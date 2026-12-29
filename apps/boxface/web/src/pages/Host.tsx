import { type FormEvent, useState } from "react";

import { api, type ImageView, type MemoryView, type StorageView } from "../api";
import { defaults } from "../describe";
import { came, isAdmin, useCaller } from "../Layout";
import { Badge, Command, FromTerminal, Pending, Say, bytes, day, shortImage, useAction } from "../ui";
import { useLoad } from "../useLoad";

async function load() {
  const [capabilities, storage, memory, images, staged, environments, templates, access] = await Promise.all([
    api.capabilities(),
    api.storage(),
    api.memory(),
    api.images(),
    api.staged(),
    api.environments(),
    api.templates(),
    api.access(),
  ]);
  return { capabilities, storage, memory, images, staged, environments, templates, access };
}

type Loaded = Awaited<ReturnType<typeof load>>;

const KINDS: { key: keyof Omit<StorageView, "total" | "free">; name: string }[] = [
  { key: "images", name: "Images" },
  { key: "profile_drives", name: "Profile drives" },
  { key: "build_caches", name: "Build caches" },
  { key: "data_disks", name: "Data disks" },
];

/** The host, for its admin: storage, memory, images, the ways in, and its limits. */
export function Host() {
  const caller = useCaller();
  if (!isAdmin(caller)) return <p className="muted">Only the host's admin sees this page.</p>;
  return <AdminHost />;
}

function AdminHost() {
  const [loaded, reload] = useLoad(load);
  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const host = loaded.value;
  return (
    <>
      <div>
        <h1>Host</h1>
        <p className="lead">Boxface {host.capabilities.version}. Only the admin sees this page.</p>
      </div>
      <div className="split even">
        <Storage storage={host.storage} />
        <Memory memory={host.memory} />
      </div>
      <Limits host={host} />
      <Images host={host} reload={reload} />
      <WaysIn host={host} />
    </>
  );
}

function Storage({ storage }: { storage: StorageView }) {
  return (
    <section className="card stack">
      <div className="title-line">
        <h2>Storage</h2>
        <span className="spacer" />
        <span>
          <strong>{bytes(storage.free)} free</strong> <span className="muted">of {bytes(storage.total)}</span>
        </span>
      </div>
      <div className="meter" role="img" aria-label={KINDS.map(({ key, name }) => `${name} ${bytes(storage[key])}`).join(", ")}>
        {KINDS.map(({ key }) => (
          <span key={key} className={`meter-${key}`} style={{ width: `${(storage[key] / storage.total) * 100}%` }} />
        ))}
      </div>
      <div className="legend">
        {KINDS.map(({ key, name }) => (
          <div key={key}>
            <span className="muted small">
              <span className={`swatch meter-${key}`} aria-hidden="true" /> {name}
            </span>
            <div>{bytes(storage[key])}</div>
          </div>
        ))}
      </div>
      <p className="hint">A profile drive is pruned by itself once a newer revision replaces it and nothing uses it.</p>
    </section>
  );
}

function Memory({ memory }: { memory: MemoryView }) {
  const kinds = [
    { key: "vms", name: `Running environments (${memory.vms})`, amount: memory.vms_promised },
    { key: "builds", name: "Profile builds", amount: memory.builds_promised },
    { key: "reserve", name: "Kept for the host", amount: memory.reserve },
  ];
  return (
    <section className="card stack">
      <div className="title-line">
        <h2>Memory</h2>
        <span className="spacer" />
        <span>
          <strong>{bytes(memory.free)} free</strong> <span className="muted">of {bytes(memory.total)}</span>
        </span>
      </div>
      <div className="meter" role="img" aria-label={kinds.map(({ name, amount }) => `${name} ${bytes(amount)}`).join(", ")}>
        {kinds.map(({ key, amount }) => (
          <span key={key} className={`meter-${key}`} style={{ width: `${(amount / memory.total) * 100}%` }} />
        ))}
      </div>
      <div className="legend">
        {kinds.map(({ key, name, amount }) => (
          <div key={key}>
            <span className="muted small">
              <span className={`swatch meter-${key}`} aria-hidden="true" /> {name}
            </span>
            <div>{bytes(amount)}</div>
          </div>
        ))}
      </div>
      <p className="hint">
        Each counts the most it may use, whether or not it uses it yet. An environment starts only if its memory and{" "}
        {bytes(memory.overhead)} more are free; a stopped one takes none.
      </p>
      <FromTerminal commands={["boxfacectl memory"]} />
    </section>
  );
}

function Images({ host, reload }: { host: Loaded; reload: () => void }) {
  const { images, staged, environments, templates } = host;
  const action = useAction();
  const main = images.find((image) => image.aliases.includes("main"));
  const template = defaults(templates)?.image;

  const usedBy = (image: ImageView) => {
    const names = environments.filter((e) => e.image === image.id).map((e) => e.name);
    if (template && (template === image.id || image.aliases.includes(template))) names.push("the defaults");
    return names;
  };

  const importIt = (source: string, makeMain: boolean) =>
    void action
      .run(async () => {
        const image = await api.importImage(source);
        if (makeMain) await api.pointAlias("main", image.id);
      }, makeMain ? `Imported ${source} as main.` : `Imported ${source}.`)
      .then((ok) => ok && reload());

  return (
    <section className="card stack">
      <div className="title-line">
        <h2>Images</h2>
        <span className="spacer" />
        <span className="muted small">
          Templates name one by an alias; <code>main</code> is the usual one
        </span>
      </div>
      {staged.map((s) => (
        <div key={s.source} className="staged">
          <span>
            <strong>Ready to import:</strong> <span className="mono">{s.source}</span>, {bytes(s.bytes)}
          </span>
          <span className="buttons">
            <button className="primary" disabled={action.busy} onClick={() => importIt(s.source, true)}>
              Import and make it main
            </button>
            <button disabled={action.busy} onClick={() => importIt(s.source, false)}>
              Import only
            </button>
          </span>
        </div>
      ))}
      <Say said={action.said} />
      {images.length === 0 ? (
        <p className="muted">
          None yet. Build one on the host with <code>images/profile-images.sh</code> and copy it into the worker's
          imports directory: it shows here, ready to import.
        </p>
      ) : (
        <div className="table-wrap">
          <table className="list plain">
            <thead>
              <tr>
                <th scope="col" style={{ width: "30%" }}>
                  Image
                </th>
                <th scope="col" style={{ width: "18%" }}>
                  Aliases
                </th>
                <th scope="col" style={{ width: "28%" }}>
                  Used by
                </th>
                <th scope="col" style={{ width: "24%" }}>
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {images.map((image) => (
                <ImageRow key={image.id} image={image} main={main} used={usedBy(image)} reload={reload} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <Alias images={images} reload={reload} />
    </section>
  );
}

function ImageRow({
  image,
  main,
  used,
  reload,
}: {
  image: ImageView;
  main: ImageView | undefined;
  used: string[];
  reload: () => void;
}) {
  const action = useAction();
  const [removing, setRemoving] = useState(false);
  const isMain = image.id === main?.id;
  return (
    <tr>
      <td>
        <div>Imported {day(image.created_at)}</div>
        <div className="mono muted small" title={image.id}>
          {shortImage(image.id)}
        </div>
      </td>
      <td>
        {image.aliases.length === 0 && <span className="muted">none</span>}
        {image.aliases.map((alias) => (
          <Badge key={alias} {...(alias === "main" ? { kind: "main" as const } : {})}>
            {alias}
          </Badge>
        ))}
      </td>
      <td>
        {used.length === 0 ? <span className="muted">nothing of yours</span> : used.join(", ")}
        <Say said={action.said} />
      </td>
      <td className="actions">
        {!isMain && !removing && (
          <button
            disabled={action.busy}
            onClick={() => void action.run(() => api.pointAlias("main", image.id)).then((ok) => ok && reload())}
          >
            Make it main
          </button>
        )}
        {image.aliases.length === 0 && !removing && (
          <button className="danger" onClick={() => setRemoving(true)}>
            Remove…
          </button>
        )}
        {removing && (
          <>
            <button
              className="danger"
              disabled={action.busy}
              onClick={() =>
                void action.run(() => api.removeImage(image.id)).then((ok) => (ok ? reload() : setRemoving(false)))
              }
            >
              Remove it
            </button>
            <button onClick={() => setRemoving(false)}>Keep it</button>
          </>
        )}
      </td>
    </tr>
  );
}

/** Points any alias at an image: made if it is new, moved if not. */
function Alias({ images, reload }: { images: ImageView[]; reload: () => void }) {
  const action = useAction();
  if (images.length === 0) return null;
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const name = String(form.get("alias"));
    const image = String(form.get("image"));
    if (await action.run(() => api.pointAlias(name, image), `Pointed ${name} at ${shortImage(image)}.`)) reload();
  };
  return (
    <details>
      <summary className="muted">Point another alias</summary>
      <form className="inline-form" onSubmit={(event) => void submit(event)}>
        <input name="alias" required placeholder="alias, such as next" spellCheck={false} aria-label="Alias" className="mono" />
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
      <Say said={action.said} />
    </details>
  );
}

/** The ways to reach this host's API from elsewhere. It changes nothing: each is set up on the host. */
function WaysIn({ host }: { host: Loaded }) {
  const caller = useCaller();
  const { ways } = host.access;
  return (
    <section className="card stack">
      <h2>Ways in</h2>
      {ways.length === 0 && <p className="muted">This server names no ways in.</p>}
      <div className="ways">
        {ways.map((way) => (
          <article key={way.name} className="way stack tight">
            <strong>{way.name}</strong>
            <p className="small">{way.state}</p>
            {way.url && (
              <p className="small mono">
                <a href={way.url}>{way.url}</a>
              </p>
            )}
            {way.steps.length > 0 && (
              <ol className="small">
                {way.steps.map((step, i) => (
                  <li key={i}>
                    {step.text}
                    {step.command && <Command text={step.command} />}
                  </li>
                ))}
              </ol>
            )}
          </article>
        ))}
      </div>
      <p className="hint">You came in {came(caller.via)}. A way is set up on the host; this page only reads.</p>
    </section>
  );
}

function Limits({ host }: { host: Loaded }) {
  const { limits } = host.capabilities;
  const limit = (n: number | undefined, unit: string) => (n === undefined ? "no limit" : `${n}${unit}`);
  return (
    <section className="card stack">
      <h2>Limits</h2>
      <div className="limits">
        <span>
          <span className="muted">Environments</span> {limit(limits.environments, "")}
        </span>
        <span>
          <span className="muted">vCPUs</span> {limit(limits.vcpus, "")}
        </span>
        <span>
          <span className="muted">Memory</span> {limit(limits.memory_mib && limits.memory_mib / 1024, " GiB")}
        </span>
        <span>
          <span className="muted">Disk</span> {limit(limits.disk_gib, " GiB")}
        </span>
      </div>
      <p className="hint">Totals across every environment on the host, set in the server's configuration.</p>
      <FromTerminal commands={["boxfacectl image list", "boxfacectl image import SOURCE --alias main"]} />
    </section>
  );
}
