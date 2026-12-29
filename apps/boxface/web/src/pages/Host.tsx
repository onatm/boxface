import { type FormEvent, useState } from "react";

import { api, type ImageView } from "../api";
import { defaults } from "../describe";
import { useHome } from "../home";
import { useCaller } from "../Layout";
import { type Size, amount, defaultSize, roomFor } from "../room";
import { Command, FromTerminal, Pending, Say, bytes, came, day, isAdmin, shortImage, useAction } from "../ui";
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
      <Headline host={host} />
      <Allowed host={host} />
      <InUse host={host} />
      <Images host={host} reload={reload} />
      <WaysIn host={host} />
      <FromTerminal
        commands={["boxfacectl memory", "boxfacectl image list", "boxfacectl image import SOURCE --alias main"]}
      />
      <p className="small muted">Boxface {host.capabilities.version}. Only the admin sees this page.</p>
    </>
  );
}

/** Whether the host itself could take one more of the default size, limits aside. */
function shortOf({ memory, storage }: Loaded, size: Size | null): string[] {
  const need = size ?? { memory_mib: 0, disk_gib: 0 };
  const short = [];
  if (memory.free < need.memory_mib * 1024 ** 2 || memory.free <= 0) short.push("memory");
  if (storage.free < need.disk_gib * 1024 ** 3 || storage.free <= 0) short.push("storage");
  return short;
}

function Headline({ host }: { host: Loaded }) {
  const { home } = useHome();
  const size = defaultSize(home.templates);
  const short = shortOf(host, size);
  const room = roomFor(host.capabilities.limits, home.usage, size);
  return (
    <div className="col tight">
      <h1>{short.length > 0 ? `The host is short of ${short.join(" and ")}` : "The host has room to spare"}</h1>
      <p className="lead">
        {bytes(host.memory.free)} of memory and {bytes(host.storage.free)} of storage are free.
        {room.count !== null && ` Your own limits leave room for ${room.count} more.`}
      </p>
    </div>
  );
}

/** What environments are given, the limits set, and what the host itself has free. */
function Allowed({ host }: { host: Loaded }) {
  const { home } = useHome();
  const { limits } = host.capabilities;
  const rows = [
    { key: "environments", name: "Environments", free: null },
    { key: "vcpus", name: "vCPUs", free: null },
    { key: "memory_mib", name: "Memory", free: `${bytes(host.memory.free)} of ${bytes(host.memory.total)}` },
    { key: "disk_gib", name: "Disk", free: `${bytes(host.storage.free)} of ${bytes(host.storage.total)}` },
  ] as const;
  return (
    <section className="col">
      <h2>What you allow, and what the host has</h2>
      <div className="table-wrap">
        <table>
          <thead>
            <tr>
              <th scope="col">
                <span className="visually-hidden">Resource</span>
              </th>
              <th scope="col" className="number">
                Given to environments
              </th>
              <th scope="col" className="number">
                You allow
              </th>
              <th scope="col" className="number">
                Free on the host
              </th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ key, name, free }) => {
              const limit = limits[key];
              return (
                <tr key={key}>
                  <th scope="row">{name}</th>
                  <td className="number">{amount(key, home.usage[key])}</td>
                  <td className="number">{limit === undefined ? "No limit" : amount(key, limit)}</td>
                  <td className="number">{free}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <p className="small muted">
        Given counts everyone's environments, stopped ones too, and disks kept from deleted ones. Free on the host is
        now: a stopped environment takes no memory, and one starts only if its memory and {bytes(host.memory.overhead)}{" "}
        more are free. You allow what the server's configuration says.
      </p>
    </section>
  );
}

/** What takes the host's memory and storage, largest use of each listed plainly. */
function InUse({ host }: { host: Loaded }) {
  const { memory, storage } = host;
  const uses = [
    {
      title: "Memory promised",
      rows: [
        [`Running environments (${memory.vms})`, memory.vms_promised],
        ["Profile builds", memory.builds_promised],
        ["Kept for the host", memory.reserve],
      ],
    },
    {
      title: "Storage in use",
      rows: [
        ["Data disks", storage.data_disks],
        ["Build caches", storage.build_caches],
        ["Profile drives", storage.profile_drives],
        ["Images", storage.images],
      ],
    },
  ] as const;
  return (
    <div className="pair">
      {uses.map(({ title, rows }) => (
        <section key={title} className="col">
          <h2>{title}</h2>
          <div className="sheet">
            {rows.map(([name, amount]) => (
              <div key={name} className="line">
                <span className="grow">{name}</span>
                <span className="mono">{bytes(amount)}</span>
              </div>
            ))}
          </div>
        </section>
      ))}
    </div>
  );
}

function Images({ host, reload }: { host: Loaded; reload: () => void }) {
  const { images, staged, environments, templates } = host;
  const action = useAction();
  const main = images.find((image) => image.aliases.includes("main"));
  const template = defaults(templates)?.image;

  const usedBy = (image: ImageView) => {
    const names = environments.filter((e) => e.image === image.id).map((e) => e.name);
    if (template && (template === image.id || image.aliases.includes(template))) names.push("new environments");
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
    <section className="col">
      <h2>Images</h2>
      {staged.map((s) => (
        <div key={s.source} className="line">
          <span className="grow">
            <b>Ready to import:</b> <span className="mono">{s.source}</span>, {bytes(s.bytes)}
          </span>
          <span className="line">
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
          <table>
            <thead>
              <tr>
                <th scope="col">Image</th>
                <th scope="col">Aliases</th>
                <th scope="col">Used by</th>
                <th scope="col">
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
        <div className="mono small muted" title={image.id}>
          {shortImage(image.id)}
        </div>
      </td>
      <td>
        {image.aliases.length === 0 ? <span className="muted">None</span> : <b className="mono">{image.aliases.join(", ")}</b>}
      </td>
      <td>
        {used.length === 0 ? <span className="muted">Nothing of yours</span> : used.join(", ")}
        <Say said={action.said} />
      </td>
      <td>
        <div className="line">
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
        </div>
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
      <summary>Point another alias</summary>
      <form className="line" onSubmit={(event) => void submit(event)}>
        <input name="alias" required placeholder="alias, such as next" spellCheck={false} aria-label="Alias" className="grow" />
        <select name="image" aria-label="Image" className="grow" required defaultValue="">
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
    <section className="col">
      <h2>Ways in</h2>
      {ways.length === 0 && <p className="muted">This server names no ways in.</p>}
      {ways.length > 0 && (
        <div className="sheet">
          {ways.map((way) => (
            <article key={way.name} className="col tight">
              <b>{way.name}</b>
              <p>{way.state}</p>
              {way.url && (
                <p className="mono small">
                  <a href={way.url}>{way.url}</a>
                </p>
              )}
              {way.steps.length > 0 && (
                <ol className="col">
                  {way.steps.map((step, i) => (
                    <li key={i} className="col tight">
                      {step.text}
                      {step.command && <Command text={step.command} />}
                    </li>
                  ))}
                </ol>
              )}
            </article>
          ))}
        </div>
      )}
      <p className="small muted">You came in {came(caller.via)}. A way is set up on the host; this page only reads.</p>
    </section>
  );
}
