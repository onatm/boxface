import { type FormEvent, useState } from "react";

import { api, type Scope, type SecretView } from "../api";
import { FromTerminal, Pending, Say, day, useAction } from "../ui";
import { useLoad } from "../useLoad";

/** The scope a form chose: every program, or only the commands typed, such as `gh git`. */
function scopeOf(form: FormData): Scope {
  if (form.get("given") === "everywhere") return "everywhere";
  const commands = String(form.get("commands") ?? "")
    .split(/\s+/)
    .filter((command) => command !== "");
  return { only: commands };
}

/** Who gets a secret, always chosen: there is no default. */
function Given({ scope, label }: { scope?: Scope; label: string }) {
  const [given, setGiven] = useState(scope === undefined ? "" : scope === "everywhere" ? "everywhere" : "only");
  return (
    <span className="given">
      <select name="given" required value={given} onChange={(event) => setGiven(event.target.value)} aria-label={`Who gets ${label}`}>
        <option value="" disabled>
          Choose
        </option>
        <option value="everywhere">Every program</option>
        <option value="only">Only these commands</option>
      </select>
      {given === "only" && (
        <input
          name="commands"
          required
          defaultValue={scope && scope !== "everywhere" ? scope.only.join(" ") : ""}
          aria-label={`Commands given ${label}`}
          placeholder="gh git"
          spellCheck={false}
          className="mono"
        />
      )}
    </span>
  );
}

/**
 * The caller's secrets, a row each. A value is sent to make a secret or replace one, and never
 * shown: the API doesn't return it.
 */
export function Secrets() {
  const [secrets, reload] = useLoad(api.secrets);
  return (
    <>
      <div>
        <h1>Secrets</h1>
        <p className="lead">
          Environment variables your programs get in every running environment. A value is sealed when saved and
          never shown again, here or anywhere.
        </p>
      </div>
      <details className="card" open={secrets.state === "loaded" && secrets.value.length === 0}>
        <summary>New secret</summary>
        <Add added={reload} />
      </details>
      <Pending loaded={secrets} />
      {secrets.state === "loaded" && secrets.value.length === 0 && <p className="card empty">No secrets yet.</p>}
      {secrets.state === "loaded" && secrets.value.length > 0 && (
        <div className="card flush table-wrap">
          <table className="list">
            <thead>
              <tr>
                <th scope="col" style={{ width: "26%" }}>
                  Variable
                </th>
                <th scope="col" style={{ width: "36%" }}>
                  Given to
                </th>
                <th scope="col" style={{ width: "12%" }}>
                  Changed
                </th>
                <th scope="col" style={{ width: "26%" }}>
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {secrets.value.map((secret) => (
                <Row key={secret.variable} secret={secret} changed={reload} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <p className="hint">
        Running environments get a change within seconds; programs already running keep what they started with.
      </p>
      <FromTerminal commands={["boxfacectl secret list", "boxfacectl secret scope VARIABLE --only gh git"]} />
    </>
  );
}

/** A value typed in a form is cleared, whether it was taken or refused. */
function clearValues(form: HTMLFormElement) {
  form.querySelectorAll<HTMLInputElement>("input[type=password]").forEach((input) => {
    input.value = "";
  });
}

function Add({ added }: { added: () => void }) {
  const action = useAction();
  // Remounts who-gets-it once a secret is saved, so the next starts unchosen.
  const [round, setRound] = useState(0);
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const element = event.currentTarget;
    const form = new FormData(element);
    const variable = String(form.get("variable"));
    const ok = await action.run(
      () => api.createSecret(variable, String(form.get("value")), scopeOf(form)),
      `Saved ${variable}.`,
    );
    clearValues(element);
    if (ok) {
      element.reset();
      setRound((n) => n + 1);
      added();
    }
  };
  return (
    <form className="add-secret section" onSubmit={(event) => void submit(event)} autoComplete="off">
      <label>
        Variable
        <input name="variable" required maxLength={128} pattern="[A-Z_][A-Z0-9_]*" spellCheck={false} placeholder="GH_TOKEN" className="mono" />
      </label>
      <label className="grow">
        Value
        <input type="password" name="value" required maxLength={8192} placeholder="Never shown again" />
      </label>
      <label>
        Given to
        <Given key={round} label="it" />
      </label>
      <button className="primary">Add</button>
      <Say said={action.said} />
    </form>
  );
}

type Editing = "value" | "scope" | "remove" | null;

function Row({ secret, changed }: { secret: SecretView; changed: () => void }) {
  const { variable, scope } = secret;
  const action = useAction();
  const [editing, setEditing] = useState<Editing>(null);

  const save = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const element = event.currentTarget;
    const form = new FormData(element);
    const ok =
      editing === "value"
        ? await action.run(() => api.replaceValue(variable, String(form.get("value"))), `Replaced ${variable}'s value.`)
        : await action.run(
            () => api.scopeSecret(variable, scopeOf(form)),
            `Changed who gets ${variable}.`,
          );
    clearValues(element);
    if (ok) {
      setEditing(null);
      changed();
    }
  };

  return (
    <tr className={editing ? "editing" : undefined}>
      <th scope="row" className="mono">
        {variable}
      </th>
      <td>
        {editing === "value" || editing === "scope" ? (
          <form id={`edit-${variable}`} className="stack tight" onSubmit={(event) => void save(event)} autoComplete="off">
            {editing === "value" ? (
              <>
                <input type="password" name="value" required maxLength={8192} aria-label={`New value for ${variable}`} placeholder="The new value" autoFocus />
                <span className="hint">Programs already running keep the old value; new ones get this.</span>
              </>
            ) : (
              <>
                <Given scope={scope} label={variable} />
                <span className="hint">Commands by their programs' file names, such as gh git.</span>
              </>
            )}
          </form>
        ) : scope === "everywhere" ? (
          <>
            <div>Every program</div>
            <div className="warn small">Your shell sees it too. Name the commands that need it to keep it from others.</div>
          </>
        ) : (
          <>
            <div className="chips">
              {scope.only.map((command) => (
                <span key={command} className="chip">
                  {command}
                </span>
              ))}
            </div>
            <div className="muted small">Not in your shell: only in these programs.</div>
          </>
        )}
        <Say said={action.said} />
      </td>
      <td className="muted">{day(secret.updated_at)}</td>
      <td className="actions">
        {editing === null && (
          <>
            <button onClick={() => setEditing("value")}>Replace value</button>
            <button onClick={() => setEditing("scope")}>Edit scope</button>
            <button className="danger" aria-label={`Remove ${variable}`} onClick={() => setEditing("remove")}>
              Remove
            </button>
          </>
        )}
        {(editing === "value" || editing === "scope") && (
          <>
            <button className="primary" form={`edit-${variable}`} disabled={action.busy}>
              Save
            </button>
            <button onClick={() => setEditing(null)}>Cancel</button>
          </>
        )}
        {editing === "remove" && (
          <>
            <button
              className="danger"
              disabled={action.busy}
              onClick={() => void action.run(() => api.removeSecret(variable)).then((ok) => ok && changed())}
            >
              Remove it and its value
            </button>
            <button onClick={() => setEditing(null)}>Keep it</button>
          </>
        )}
      </td>
    </tr>
  );
}
