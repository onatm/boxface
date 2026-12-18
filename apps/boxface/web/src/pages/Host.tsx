import { api, type StorageView } from "../api";
import { useCaller } from "../Layout";
import { Pending, bytes, useAct } from "../ui";
import { useLoad } from "../useLoad";

async function load(admin: boolean) {
  const [capabilities, storage] = await Promise.all([api.capabilities(), admin ? api.storage() : Promise.resolve(null)]);
  return { capabilities, storage };
}

const KINDS: { key: keyof Omit<StorageView, "total" | "free">; name: string }[] = [
  { key: "images", name: "Images" },
  { key: "profile_drives", name: "Profile drives" },
  { key: "build_caches", name: "Build caches" },
  { key: "data_disks", name: "Data disks" },
];

/** The host: its storage, what limits it sets, and the server's version. */
export function Host() {
  const admin = useCaller().authority === "admin";
  const [loaded, reload] = useLoad(() => load(admin));
  const act = useAct();
  if (loaded.state !== "loaded") return <Pending loaded={loaded} />;
  const { capabilities, storage } = loaded.value;
  const limits = capabilities.limits;
  const limit = (n: number | undefined, unit: string) => (n === undefined ? "no limit" : `${n}${unit}`);

  return (
    <>
      <h1>Host</h1>
      <p className="lead">Boxface {capabilities.version}.</p>
      {storage && (
        <>
          <h2>Storage</h2>
          <div className="card">
            <p>
              {bytes(storage.free)} free of {bytes(storage.total)}.
            </p>
            <div className="meter" role="img" aria-label="How the storage is used">
              {KINDS.map(({ key }) => (
                <span key={key} className={`meter-${key}`} style={{ width: `${(storage[key] / storage.total) * 100}%` }} />
              ))}
            </div>
            <table>
              <tbody>
                {KINDS.map(({ key, name }) => (
                  <tr key={key}>
                    <td>
                      <span className={`swatch meter-${key}`} aria-hidden="true" /> {name}
                    </td>
                    <td className="actions">{bytes(storage[key])}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
      <h2>Your build cache</h2>
      <div className="card">
        <p className="muted">
          Profile builds keep what they downloaded and built, so the next build is quicker. Clearing it frees the space;
          your next build fills it again. It can't be cleared while one of your builds runs.
        </p>
        <button
          className="danger"
          onClick={() => void act(api.clearBuildCache, "Cleared your build cache.").then((ok) => ok && reload())}
        >
          Clear it
        </button>
      </div>
      <h2>Limits</h2>
      <div className="card table-wrap">
        <table>
          <tbody>
            <tr>
              <td>Environments</td>
              <td className="actions">{limit(limits.environments, "")}</td>
            </tr>
            <tr>
              <td>vCPUs</td>
              <td className="actions">{limit(limits.vcpus, "")}</td>
            </tr>
            <tr>
              <td>Memory</td>
              <td className="actions">{limit(limits.memory_mib, " MiB")}</td>
            </tr>
            <tr>
              <td>Disk</td>
              <td className="actions">{limit(limits.disk_gib, " GiB")}</td>
            </tr>
          </tbody>
        </table>
        <p className="hint">Totals across every environment not deleted, from the server's configuration.</p>
      </div>
    </>
  );
}
