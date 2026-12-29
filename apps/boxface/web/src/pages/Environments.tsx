import { Navigate, useLocation, useParams } from "react-router";

import { useHome } from "../home";
import { Progress, useOperations } from "../operations";
import { Box, useWide } from "../ui";
import { Environment } from "./Environment";
import { FirstRun, needsSetup } from "./FirstRun";

/** The first screen: what setting up needs, else the first environment, which the rail lists with the rest. */
export function Start() {
  const { home, ask } = useHome();
  const wide = useWide();
  const { state } = useLocation();
  if (needsSetup(home)) return <FirstRun />;
  const first = home.environments.find((e) => e.id !== state?.deleted && e.observed.state !== "deleting");
  if (first) return wide ? <Navigate to={`/environments/${encodeURIComponent(first.name)}`} replace /> : null;
  return (
    <>
      <div className="col tight">
        <h1>Nothing is running</h1>
        <p className="lead">You have no environments. A new one needs only a name.</p>
      </div>
      {wide && (
        <div className="line">
          <button className="primary" onClick={() => ask("create")}>
            New environment
          </button>
        </div>
      )}
    </>
  );
}

/** The environment the address names. */
export function Environments() {
  const { home } = useHome();
  const operations = useOperations();
  const name = useParams().name ?? "";
  const { state } = useLocation();
  const environment = home.environments.find((e) => e.name === name);
  if (environment) return <Environment key={environment.id} environment={environment} />;
  const creating = operations.of(state?.creating);
  if (creating) {
    return (
      <>
        <div className="line">
          <Box tone={creating.ended === "failed" ? "bad" : "moving"} large />
          <h1 className="name">
            <span className="mono">{name}</span> {creating.ended === "failed" ? "failed" : "is being made"}
          </h1>
        </div>
        <Progress followed={creating} />
      </>
    );
  }
  return <p className="muted">You have no environment named {name}, or it was deleted.</p>;
}
