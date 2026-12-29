import { type FormEvent, useState } from "react";
import { useNavigate } from "react-router";

import { api, type CreateEnvironment } from "./api";
import { DEFAULT, defaults, latestReady } from "./describe";
import { useHome } from "./home";
import { useOperations } from "./operations";
import { type Left, type Size, amount, defaultSize, roomFor, sizeWords } from "./room";
import { Dialog, Say, day, gib, imageName, useAction } from "./ui";

type Choice = "default" | "double" | "custom";

const FIELDS: { key: keyof Size; name: string; unit: string; min: number; step: number }[] = [
  { key: "vcpus", name: "vCPUs", unit: "", min: 1, step: 1 },
  { key: "memory_mib", name: "Memory", unit: "GiB", min: 0.25, step: 0.25 },
  { key: "disk_gib", name: "Disk", unit: "GiB", min: 1, step: 1 },
];

type Typed = Record<keyof Size, string>;

function typedFrom(size: Size | null): Typed {
  return size
    ? { vcpus: String(size.vcpus), memory_mib: String(gib(size.memory_mib)), disk_gib: String(size.disk_gib) }
    : { vcpus: "", memory_mib: "", disk_gib: "" };
}

/** The size typed, or `null` until every part is a number that may be one. */
function sizeFrom(typed: Typed): Size | null {
  const [vcpus, memory, disk] = [Number(typed.vcpus), Number(typed.memory_mib), Number(typed.disk_gib)];
  if (!(vcpus > 0 && memory > 0 && disk > 0)) return null;
  return { vcpus, memory_mib: Math.round(memory * 1024), disk_gib: disk };
}

/** A new environment: a name, a size within what is left, and what it is made from. */
export function Create({ close }: { close: () => void }) {
  const { home, reload } = useHome();
  const operations = useOperations();
  const navigate = useNavigate();
  const action = useAction();
  const { limits } = home.capabilities;
  const saved = defaults(home.templates);
  const base = defaultSize(home.templates);
  const double = base && { vcpus: base.vcpus * 2, memory_mib: base.memory_mib * 2, disk_gib: base.disk_gib * 2 };
  const { lefts: allowed } = roomFor(limits, home.usage, base);
  // A create starts it too, so the host's free memory holds as well as the limits.
  const now = home.usage.largest_start_mib;
  const memory = allowed.find((left) => left.key === "memory_mib");
  const short = now !== undefined && now < (memory?.left ?? Infinity);
  const free: Left | null = short ? { key: "memory_mib", name: "Memory", limit: now, left: now, fits: null } : null;
  const lefts = free ? [...allowed.map((left) => (left === memory ? free : left)), ...(memory ? [] : [free])] : allowed;
  const over = (size: Size | null) =>
    size ? lefts.filter((left) => left.key !== "environments" && size[left.key] > left.left) : [];

  const [choice, setChoice] = useState<Choice>(base && over(base).length === 0 ? "default" : "custom");
  const [typed, setTyped] = useState(typedFrom(base));
  const [changing, setChanging] = useState(!saved?.image || !base);
  const aliases = home.images.flatMap((image) => image.aliases);
  const [image, setImage] = useState(saved?.image ?? (aliases.includes("main") ? "main" : ""));
  const [profile, setProfile] = useState(saved?.profile ?? "");
  const [keep, setKeep] = useState(!base);
  const [submitting, setSubmitting] = useState(false);

  const size = choice === "default" ? base : choice === "double" ? double : sizeFrom(typed);
  const problems = over(size);
  const after =
    size &&
    problems.length === 0 &&
    roomFor(
      limits,
      {
        environments: home.usage.environments + 1,
        vcpus: home.usage.vcpus + size.vcpus,
        memory_mib: home.usage.memory_mib + size.memory_mib,
        disk_gib: home.usage.disk_gib + size.disk_gib,
      },
      base,
    ).count;
  const different = choice !== "default" || changing;

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!size) return;
    const name = String(new FormData(event.currentTarget).get("name"));
    const body: CreateEnvironment = { name };
    if (choice !== "default") Object.assign(body, size);
    if (changing) Object.assign(body, { image, profile: profile === "" ? null : profile });
    setSubmitting(true);
    if (different && keep) {
      const template = { image, profile: profile === "" ? null : profile, ...size };
      if (!(await action.run(() => api.saveTemplate(DEFAULT, template)))) {
        setSubmitting(false);
        return;
      }
    }
    action.clear();
    let began = false;
    const result = await operations.start(async () => {
      const operation = await api.create(body);
      began = true;
      close();
      navigate(`/environments/${encodeURIComponent(name)}`, { state: { creating: operation.environment } });
      return operation;
    }, reload);
    if (!began && result.error) {
      setSubmitting(false);
      action.fail(result.error);
    }
  };

  const pick = (value: Choice, name: string, of: Size | null) =>
    of && (
      <button type="button" aria-pressed={choice === value} disabled={over(of).length > 0} onClick={() => setChoice(value)}>
        <b>{name}</b>
        {over(of).length > 0 ? (
          <span>{over(of).every((left) => left === free) ? "More memory than is free now" : "Larger than what is left"}</span>
        ) : (
          <>
            <span>{of.vcpus} vCPU</span>
            <span>{gib(of.memory_mib)} GiB memory</span>
            <span>{of.disk_gib} GiB disk</span>
          </>
        )}
      </button>
    );
  const system = home.images.find((i) => i.id === image || i.aliases.includes(image));
  const history = home.histories.find((h) => h.name === profile);
  const revision = history && latestReady(history);

  return (
    <Dialog label="New environment" close={close}>
      <form className="col loose" onSubmit={(event) => void submit(event)} onChange={action.clear} autoComplete="off">
        <h1>New environment</h1>
        <label>
          Name
          <input autoFocus name="name" required pattern="[a-z][a-z0-9\-]*" maxLength={63} placeholder="dev" spellCheck={false} />
        </label>

        {base && (
          <div className="col tight" role="group" aria-label="Size">
            <span className="small muted">Size</span>
            <div className="picks">
              {pick("default", "Default", base)}
              {pick("double", "Double", double)}
              <button type="button" aria-pressed={choice === "custom"} onClick={() => setChoice("custom")}>
                <b>Custom</b>
                {lefts
                  .filter((left) => left.key !== "environments")
                  .map((left) => (
                    <span key={left.key}>
                      Up to {amount(left.key, left.left)} {CARD[left.key]}
                    </span>
                  ))}
              </button>
            </div>
          </div>
        )}
        {choice === "custom" && (
          <div className="fields">
            {FIELDS.map(({ key, name, unit, min, step }) => {
              const left = lefts.find((l) => l.key === key);
              return (
                <label key={key}>
                  {left ? `${name}, up to ${amount(key, left.left)}` : unit ? `${name}, ${unit}` : name}
                  <input
                    type="number"
                    required
                    min={min}
                    step={step}
                    value={typed[key]}
                    aria-invalid={problems.some((l) => l.key === key)}
                    aria-describedby="over"
                    onChange={(event) => setTyped({ ...typed, [key]: event.target.value })}
                  />
                </label>
              );
            })}
          </div>
        )}
        <div id="over" className="small bad" aria-live="polite" hidden={problems.length === 0}>
          {size &&
            problems.map((left) => (
              <p key={left.key}>
                {amount(left.key, left.key === "environments" ? 1 : size[left.key])} {WORDS[left.key]} is more than the{" "}
                {amount(left.key, left.left)} {left === free ? MEMORY_NOW : "left."}
              </p>
            ))}
        </div>

        {changing ? (
          <div className="fields">
            <label>
              Tools
              <select value={profile} onChange={(event) => setProfile(event.target.value)}>
                <option value="">None</option>
                {home.histories.map((h) => {
                  const ready = latestReady(h);
                  return (
                    <option key={h.name} value={h.name}>
                      {h.name}, {ready ? `revision ${ready.number}` : "not built yet"}
                    </option>
                  );
                })}
              </select>
            </label>
            <label>
              System
              <select value={image} required onChange={(event) => setImage(event.target.value)}>
                <option value="" disabled>
                  Choose one
                </option>
                {home.images.flatMap((i) =>
                  i.aliases.map((alias) => (
                    <option key={alias} value={alias}>
                      {alias}, imported {day(i.created_at)}
                    </option>
                  )),
                )}
                {system && system.id === image && <option value={image}>{imageName(image, home.images)}</option>}
              </select>
            </label>
          </div>
        ) : (
          <div className="line">
            <span className="grow">
              {profile === "" ? (
                "With no tools"
              ) : (
                <>
                  With <b>{profile}</b>
                  {revision ? `, revision ${revision.number}` : ", which isn't built yet"}
                </>
              )}
              , on <span className="mono">{system ? imageName(system.id, home.images) : image}</span>
            </span>
            <button type="button" className="link" onClick={() => setChanging(true)}>
              Change
            </button>
          </div>
        )}
        {different && (
          <label className="choice">
            <input type="checkbox" checked={keep} onChange={(event) => setKeep(event.target.checked)} />
            <span>
              Make this my default
              <span className="small">{size ? `${sizeWords(size)}, with these tools and system.` : "Its size, tools and system."}</span>
            </span>
          </label>
        )}

        {typeof after === "number" && (
          <p className="foot small muted">
            {after === 0 ? "Leaves no room for another" : `Leaves room for ${after} more`}
            {base ? " at your default size." : "."}
          </p>
        )}
        <Say said={action.said} />
        <div className="line">
          <button className="primary" disabled={submitting || problems.length > 0}>
            Create and start
          </button>
          <button type="button" onClick={close}>
            Cancel
          </button>
        </div>
      </form>
    </Dialog>
  );
}

const MEMORY_NOW = "the host has free to start one now. Stopping a running environment frees its memory.";
const WORDS = { environments: "environment", vcpus: "vCPUs", memory_mib: "of memory", disk_gib: "of disk" };
const CARD = { environments: "", vcpus: "vCPU", memory_mib: "memory", disk_gib: "disk" };
