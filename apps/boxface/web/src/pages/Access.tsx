import { api, type Via } from "../api";
import { useCaller } from "../Layout";
import { useLoad } from "../useLoad";

/** How the caller came, in a sentence. */
export function connected(via: Via): string {
  switch (via.kind) {
    case "host":
      return "You're connected from this host: through its socket, or a tunnel to it.";
    case "network":
      return `You're connected over ${via.network}, as ${via.login}.`;
  }
}

/** The ways to reach this host's API from elsewhere. It changes nothing: each is set up on the host. */
export function Access() {
  const caller = useCaller();
  const [access] = useLoad(api.access);
  return (
    <>
      <h1>Access</h1>
      <p className="lead">{connected(caller.via)}</p>
      {access.state === "loading" && <p className="empty">Loading…</p>}
      {access.state === "failed" && (
        <p className="error" role="alert">
          {access.error.message}
        </p>
      )}
      {access.state === "loaded" && access.value.ways.length === 0 && (
        <p className="empty">This server names no ways in.</p>
      )}
      {access.state === "loaded" &&
        access.value.ways.map((way) => (
          <section key={way.name}>
            <h2>{way.name}</h2>
            <article>
              <p>{way.state}</p>
              {way.url && (
                <p className="url">
                  <a href={way.url}>{way.url}</a>
                </p>
              )}
              {way.steps.length > 0 && (
                <ol>
                  {way.steps.map((step, i) => (
                    <li key={i}>
                      {step.text}
                      {step.command && (
                        <pre>
                          <code>{step.command}</code>
                        </pre>
                      )}
                    </li>
                  ))}
                </ol>
              )}
            </article>
          </section>
        ))}
    </>
  );
}
