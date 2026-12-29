import { type FormEvent, useState } from "react";
import { Link } from "react-router";

import { type ImageView, type RetainedDiskView, api } from "../api";
import { defaults } from "../describe";
import { useHome } from "../home";
import { useCaller } from "../Layout";
import { useOperations } from "../operations";
import { type Size, amount, defaultSize, roomFor, sizeWords } from "../room";
import { Command, CommandRow, FromTerminal, Pending, Say, bytes, came, day, isAdmin, shortImage, type Part, useAction } from "../ui";
import { useLoad } from "../useLoad";

async function load() {
  const [capabilities, storage, memory, images, staged, environments, templates, access, disks] = await Promise.all([
    api.capabilities(),
    api.storage(),
    api.memory(),
    api.images(),
    api.staged(),
    api.environments(),
    api.templates(),
    api.access(),
    api.disks(),
  ]);
  return { capabilities, storage, memory, images, staged, environments, templates, access, disks };
}

type Loaded = Awaited<ReturnType<typeof load>>;

/** The host, for its admin: whether another environment fits, what takes its memory and disk, its limits, images and the ways in. */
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
      <MemoryLeft host={host} />
      <DiskLeft host={host} />
      <FreeDisk host={host} reload={reload} />
      <Allowed host={host} />
      <Images host={host} reload={reload} />
      <WaysIn host={host} />
      <FromTerminal
        commands={[
          { what: "See what the host's memory is promised to", parts: ["boxfacectl memory"] },
          { what: "List the images", parts: ["boxfacectl image list"] },
          {
            what: "Import a staged image, and make it main",
            parts: ["boxfacectl image import ", host.staged[0]?.source ?? { field: "Staged image", hint: "base" }, " --alias main"],
          },
        ]}
      />
      <p className="small muted">Boxface {host.capabilities.version}. Only the admin sees this page.</p>
    </>
  );
}

const MIB = 1024 ** 2;
const GIB = 1024 ** 3;

/** Bytes in GiB, always: two places below 10, one from there, so that what is listed adds up. */
const inGib = (n: number) => (n / GIB).toFixed(n < 10 * GIB ? 2 : 1);

/** What one more environment of a size needs of the host, and what is left for it. */
function oneMore({ memory, storage }: Loaded, size: Size) {
  return {
    memory: { needs: size.memory_mib * MIB + memory.overhead, left: memory.free },
    // An older worker doesn't say what disks may grow to: what is free is the most it could be.
    disk: { needs: size.disk_gib * GIB, left: storage.largest_disk ?? storage.free },
  };
}

function Headline({ host }: { host: Loaded }) {
  const { home } = useHome();
  const size = defaultSize(home.templates);
  const allowed = roomFor(host.capabilities.limits, home.usage, size);
  if (allowed.none || allowed.count === 0) {
    return (
      <div className="col tight">
        <h1>Your limits leave no room for another</h1>
        <p className="lead">{size ? `At your default size: ${sizeWords(size)}. ` : ""}Delete an environment, or raise them.</p>
      </div>
    );
  }
  if (!size) {
    return (
      <div className="col tight">
        <h1>{inGib(host.memory.free)} GiB of memory left</h1>
        <p className="lead">And {inGib(host.storage.largest_disk ?? host.storage.free)} GiB of disk, for more environments.</p>
      </div>
    );
  }
  const { memory, disk } = oneMore(host, size);
  const short = [
    ...(memory.needs > memory.left ? [{ ...memory, name: "memory" }] : []),
    ...(disk.needs > disk.left ? [{ ...disk, name: "disk" }] : []),
  ];
  if (short.length === 0) {
    const fits = Math.min(Math.floor(memory.left / memory.needs), Math.floor(disk.left / disk.needs));
    const count = Math.min(fits, allowed.count ?? fits);
    return (
      <div className="col tight">
        <h1>Room to run {count} more</h1>
        <p className="lead">
          At your default size: {sizeWords(size)}.
          {allowed.count !== null && allowed.count > fits && ` Your limits allow ${allowed.count}, but the host has less.`}
        </p>
      </div>
    );
  }
  const stop =
    short.length === 1 && memory.needs > memory.left
      ? host.environments
          .filter((e) => e.observed.state === "running")
          .map((e) => ({ name: e.name, frees: e.memory_mib * MIB + host.memory.overhead }))
          .sort((a, b) => a.frees - b.frees)
          .find(({ frees }) => memory.left + frees >= memory.needs)
      : undefined;
  return (
    <div className="col">
      <div className="col tight">
        <h1>No room to start another now</h1>
        <p className="lead">
          One at your default size needs{" "}
          {short.map(({ name, needs, left }) => `${inGib(needs)} GiB of ${name}, and ${inGib(left)} GiB is left`).join("; ")}.
          {stop && ` Stopping ${stop.name} frees up to ${inGib(stop.frees)} GiB.`}
        </p>
      </div>
      {stop && (
        <div>
          <Link className="button" to={`/environments/${encodeURIComponent(stop.name)}`}>
            Go to {stop.name}
          </Link>
        </div>
      )}
    </div>
  );
}

interface Share {
  name: string;
  bytes: number;
  /** Who has it: the host, a running environment, a disk that is only kept, or nobody. */
  of: "host" | "run" | "kept" | "left";
}

/** What the host has of one thing, drawn to scale, with what one more environment needs under it. */
function Scale({
  title,
  total,
  shares,
  more,
  note,
}: {
  title: string;
  total: number;
  shares: Share[];
  more: { needs: number; left: number } | null;
  note: string;
}) {
  const shown = shares.filter((share) => share.bytes > 0 || share.of === "left");
  const taken = shown.filter((share) => share.of !== "left").map((share) => `${share.name} ${inGib(share.bytes)}`);
  const short = more !== null && more.needs > more.left;
  const width = more ? Math.min(100, (more.needs / total) * 100) : 0;
  return (
    <section className="col tight">
      <div className="line">
        <h2 className="grow">{title}</h2>
        <span className="muted">The host has {inGib(total)} GiB</span>
      </div>
      <div className="scale" aria-hidden="true">
        {shown.map((share, i) => (
          <span key={i} className={share.of} style={{ flexGrow: share.bytes / total }}>
            <span>{share.name}</span>
          </span>
        ))}
      </div>
      {more && (
        <>
          <div className={short ? "scale-more short" : "scale-more"} style={{ width: `${width}%` }} aria-hidden="true">
            {width > 30 && "One more"}
          </div>
          <p className={short ? "warn" : undefined}>
            One more needs {inGib(more.needs)} GiB, and {inGib(more.left)} is left.
          </p>
        </>
      )}
      <p className="small muted">
        {taken.join(", ")}. {note}
      </p>
    </section>
  );
}

function MemoryLeft({ host }: { host: Loaded }) {
  const { memory, environments } = host;
  const size = defaultSize(host.templates);
  const own = environments
    .filter((e) => e.observed.state === "running")
    .map((e): Share => ({ name: e.name, bytes: e.memory_mib * MIB + memory.overhead, of: "run" }));
  const others = memory.vms_promised - own.reduce((sum, share) => sum + share.bytes, 0);
  const programs = memory.total - memory.reserve - memory.vms_promised - memory.builds_promised - memory.free;
  return (
    <Scale
      title="Memory"
      total={memory.total}
      shares={[
        { name: "The host", bytes: memory.reserve, of: "host" },
        { name: "Other programs", bytes: programs, of: "host" },
        ...own,
        { name: "Other environments", bytes: others, of: "run" },
        { name: "A profile build", bytes: memory.builds_promised, of: "run" },
        { name: "Left", bytes: memory.free, of: "left" },
      ]}
      more={size && oneMore(host, size).memory}
      note="Stopped environments take none."
    />
  );
}

function DiskLeft({ host }: { host: Loaded }) {
  const { storage, environments } = host;
  const size = defaultSize(host.templates);
  const full = storage.data_disks_full;
  const left = storage.largest_disk ?? storage.free;
  const own = environments.map((e): Share => ({
    name: e.name,
    bytes: e.disk.size_gib * GIB,
    of: e.observed.state === "running" ? "run" : "kept",
  }));
  const disks: Share[] =
    full === undefined
      ? [{ name: "Data disks", bytes: storage.data_disks, of: "run" }]
      : [...own, { name: "Other disks", bytes: full - own.reduce((sum, share) => sum + share.bytes, 0), of: "kept" }];
  return (
    <Scale
      title="Disk"
      total={storage.total}
      shares={[
        { name: "Everything else", bytes: storage.total - left - (full ?? storage.data_disks), of: "host" },
        ...disks,
        { name: "Left", bytes: left, of: "left" },
      ]}
      more={size && oneMore(host, size).disk}
      note={full === undefined ? "Disks may still grow into what is left." : "Each disk counts at its full size."}
    />
  );
}

/** What can go to make room on the disk: the caller's kept disks, and their build cache. */
function FreeDisk({ host, reload }: { host: Loaded; reload: () => void }) {
  const action = useAction();
  if (host.disks.length === 0 && host.storage.build_caches === 0) return null;
  return (
    <section className="col">
      <h2>Free some disk</h2>
      <div className="sheet">
        {host.disks.map((disk) => (
          <KeptDisk key={disk.environment} disk={disk} reload={reload} />
        ))}
        {host.storage.build_caches > 0 && (
          <div className="line">
            <div className="grow">
              <b>Your build cache</b>
              <p className="small muted">The next profile build is slower without it</p>
              <Say said={action.said} />
            </div>
            <button
              disabled={action.busy}
              onClick={() => void action.run(api.clearBuildCache, "Cleared.").then((ok) => ok && reload())}
            >
              Clear build cache
            </button>
          </div>
        )}
      </div>
    </section>
  );
}

/** A disk kept from a deleted environment, and purging it, once asked again. */
function KeptDisk({ disk, reload }: { disk: RetainedDiskView; reload: () => void }) {
  const { reload: reloadHome } = useHome();
  const operations = useOperations();
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const purge = async () => {
    setBusy(true);
    setError(null);
    const result = await operations.start(() => api.remove(disk.environment, "purge"));
    setBusy(false);
    setAsking(false);
    if (result.ok) {
      reload();
      reloadHome();
    } else setError(result.error ?? "It failed.");
  };
  return (
    <div className="line">
      <div className="grow">
        <b className="mono">{disk.name}</b>
        <p className="small muted">
          {disk.size_gib} GiB disk, kept when it was deleted {day(disk.deleted_at)}
        </p>
        <Say said={error === null ? null : { kind: "error", text: error }} />
      </div>
      {asking ? (
        <>
          <button className="danger" disabled={busy} onClick={() => void purge()}>
            {busy ? "Purging…" : "Purge it for good"}
          </button>
          <button disabled={busy} onClick={() => setAsking(false)}>
            Keep it
          </button>
        </>
      ) : (
        <button className="danger" aria-label={`Purge the disk of ${disk.name}`} onClick={() => setAsking(true)}>
          Purge…
        </button>
      )}
    </div>
  );
}

/** The limits set, and what is counted against them. */
function Allowed({ host }: { host: Loaded }) {
  const { home } = useHome();
  const { limits } = host.capabilities;
  const rows = [
    { key: "environments", name: "Environments", over: false },
    { key: "vcpus", name: "vCPUs", over: false },
    { key: "memory_mib", name: "Memory", over: (limits.memory_mib ?? 0) * MIB > host.memory.total },
    { key: "disk_gib", name: "Disk", over: (limits.disk_gib ?? 0) * GIB > host.storage.total },
  ] as const;
  return (
    <section className="col">
      <h2>Your limits</h2>
      <div className="table-wrap narrow">
        <table>
          <thead>
            <tr>
              <th scope="col">Limit</th>
              <th scope="col" className="number">
                Counted
              </th>
              <th scope="col" className="number">
                At most
              </th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ key, name, over }) => {
              const limit = limits[key];
              return (
                <tr key={key}>
                  <th scope="row">
                    {name}
                    {over && <p className="small warn">More than the host has</p>}
                  </th>
                  <td className="number">{amount(key, home.usage[key])}</td>
                  <td className="number">{limit === undefined ? "No limit" : amount(key, limit)}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <p className="small muted">
        They count everyone's environments, stopped ones too, and disks kept from deleted ones. Change them in the
        server's configuration, <span className="mono">boxface.toml</span>.
      </p>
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
        <div className="col tight muted">
          <p>None yet. Build one on the host, and copy it into the worker's imports directory: it shows here, ready to import.</p>
          <Command text="images/profile-images.sh" />
        </div>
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
/** A command's parts, with a field for each `<name>` in it, which only the reader knows. */
const partsOf = (command: string): Part[] =>
  command
    .split(/<([^<>]+)>/)
    .map((part, i) => (i % 2 ? { field: part, hint: part } : part));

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
                    <li key={i}>
                      {step.command ? <CommandRow what={step.text} parts={partsOf(step.command)} /> : step.text}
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
