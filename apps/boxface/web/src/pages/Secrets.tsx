import { type FormEvent, useState } from "react";

import { type Scope, type SecretView, api } from "../api";
import { Dialog, FromTerminal, Pending, Say, day, useAction } from "../ui";
import { useLoad } from "../useLoad";

type Given = "everywhere" | "only" | null;

/** The scope chosen: every program, or only the commands typed, such as `gh git`. */
function scopeOf(given: Given, commands: string): Scope {
  if (given === "everywhere") return "everywhere";
  return { only: commands.split(/[\s,]+/).filter((command) => command !== "") };
}

/**
 * The caller's secrets, a row each. A value is sent to make a secret or replace one, and never
 * shown: the API doesn't return it.
 */
export function Secrets() {
  const [secrets, reload] = useLoad(api.secrets);
  const [asking, setAsking] = useState<SecretView | "new" | null>(null);
  if (secrets.state !== "loaded") return <Pending loaded={secrets} />;
  const saved = secrets.value;
  const done = () => {
    setAsking(null);
    reload();
  };
  return (
    <>
      <div className="line">
        <div className="col tight grow">
          <h1>{saved.length === 0 ? "No secrets yet" : `${saved.length} ${saved.length === 1 ? "secret" : "secrets"}, sealed`}</h1>
          <p className="lead">
            Your programs get them as environment variables in every running environment. A saved value is never shown
            again.
          </p>
        </div>
        <button className="primary" onClick={() => setAsking("new")}>
          New secret
        </button>
      </div>
      {saved.length > 0 && (
        <div className="sheet">
          {saved.map((secret) => (
            <Row key={secret.variable} secret={secret} edit={() => setAsking(secret)} />
          ))}
        </div>
      )}
      <p className="small muted">
        Running environments get a change within seconds. Programs already open keep what they started with.
      </p>
      <FromTerminal
        commands={[
          { what: "List your secrets, without their values", parts: ["boxfacectl secret list"] },
          {
            what: "Give one only to the commands you name",
            parts: [
              "boxfacectl secret scope ",
              { field: "Variable", hint: "GH_TOKEN" },
              " --only ",
              { field: "Commands", hint: "gh git", raw: true },
            ],
          },
        ]}
      />
      {asking === "new" && <New close={() => setAsking(null)} done={done} />}
      {asking && asking !== "new" && <Edit secret={asking} close={() => setAsking(null)} done={done} changed={reload} />}
    </>
  );
}

function Row({ secret, edit }: { secret: SecretView; edit: () => void }) {
  const { variable, scope } = secret;
  return (
    <div className="line">
      <b className="mono key wide">{variable}</b>
      <div className="grow">
        {scope === "everywhere" ? (
          <>
            Every program
            <p className="small warn">Your shell sees it too. Name the commands that need it to keep it from others.</p>
          </>
        ) : (
          <>
            Only <span className="mono">{scope.only.join(", ")}</span>
            <p className="small muted">Not in your shell</p>
          </>
        )}
      </div>
      <span className="small muted">Changed {day(secret.updated_at)}</span>
      <button aria-label={`Edit ${variable}`} onClick={edit}>
        Edit…
      </button>
    </div>
  );
}

/** Who gets a secret, always chosen: a new one starts with neither. */
function WhoGetsIt({
  given,
  setGiven,
  commands,
  setCommands,
}: {
  given: Given;
  setGiven: (given: Given) => void;
  commands: string;
  setCommands: (commands: string) => void;
}) {
  return (
    <fieldset>
      <legend>Who gets it</legend>
      <label className="choice">
        <input type="radio" name="given" required checked={given === "only"} onChange={() => setGiven("only")} />
        <span>
          <b>Only these commands</b>
          <span className="small">Your shell doesn't see it.</span>
        </span>
      </label>
      {given === "only" && (
        <label className="under">
          Commands, by their programs' file names
          <input required value={commands} onChange={(event) => setCommands(event.target.value)} placeholder="gh git" spellCheck={false} />
        </label>
      )}
      <label className="choice">
        <input type="radio" name="given" checked={given === "everywhere"} onChange={() => setGiven("everywhere")} />
        <span>
          <b>Every program</b>
          <span className="small">Your shell sees it too.</span>
        </span>
      </label>
    </fieldset>
  );
}

function New({ close, done }: { close: () => void; done: () => void }) {
  const action = useAction();
  const [given, setGiven] = useState<Given>(null);
  const [commands, setCommands] = useState("");
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const element = event.currentTarget;
    const form = new FormData(element);
    const ok = await action.run(() =>
      api.createSecret(String(form.get("variable")), String(form.get("value")), scopeOf(given, commands)),
    );
    clearValue(element);
    if (ok) done();
  };
  return (
    <Dialog label="New secret" close={close}>
      <form className="col loose" onSubmit={(event) => void submit(event)} autoComplete="off">
        <h1>New secret</h1>
        <label>
          Variable
          <input autoFocus name="variable" required maxLength={128} pattern="[A-Z_][A-Z0-9_]*" spellCheck={false} placeholder="GH_TOKEN" />
        </label>
        <label>
          Value, never shown again
          <input type="password" name="value" required maxLength={8192} autoComplete="new-password" />
        </label>
        <WhoGetsIt given={given} setGiven={setGiven} commands={commands} setCommands={setCommands} />
        <Say said={action.said} />
        <div className="line">
          <button className="primary" disabled={action.busy}>
            Save secret
          </button>
          <button type="button" onClick={close}>
            Cancel
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/** Replaces a secret's value, changes who gets it, or removes it. */
function Edit({
  secret,
  close,
  done,
  changed,
}: {
  secret: SecretView;
  close: () => void;
  done: () => void;
  changed: () => void;
}) {
  const { variable, scope } = secret;
  const action = useAction();
  const [given, setGiven] = useState<Given>(scope === "everywhere" ? "everywhere" : "only");
  const [commands, setCommands] = useState(scope === "everywhere" ? "" : scope.only.join(" "));
  const [removing, setRemoving] = useState(false);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const element = event.currentTarget;
    const value = String(new FormData(element).get("value"));
    const next = scopeOf(given, commands);
    // Who gets it first, so a new value never reaches a program just taken off the list.
    const ok = await action.run(async () => {
      if (JSON.stringify(next) !== JSON.stringify(scope)) {
        await api.scopeSecret(variable, next);
        changed();
      }
      if (value !== "") await api.replaceValue(variable, value);
    });
    clearValue(element);
    if (ok) done();
  };

  if (removing) {
    return (
      <Dialog key="remove" label={`Remove ${variable}`} close={close}>
        <div className="col loose">
          <h1>Remove {variable}?</h1>
          <p>Its value goes too, and can't be read back first. Programs already open keep it until they end.</p>
          <Say said={action.said} />
          <div className="line">
            <button
              className="danger"
              disabled={action.busy}
              onClick={() => void action.run(() => api.removeSecret(variable)).then((ok) => ok && done())}
            >
              Remove it and its value
            </button>
            <button onClick={() => setRemoving(false)}>Keep it</button>
          </div>
        </div>
      </Dialog>
    );
  }
  return (
    <Dialog key="edit" label={`Edit ${variable}`} close={close}>
      <form className="col loose" onSubmit={(event) => void submit(event)} autoComplete="off">
        <h1>{variable}</h1>
        <label>
          New value; leave it empty to keep the one saved
          <input type="password" name="value" maxLength={8192} autoComplete="new-password" />
        </label>
        <WhoGetsIt given={given} setGiven={setGiven} commands={commands} setCommands={setCommands} />
        <Say said={action.said} />
        <div className="line">
          <button className="primary" disabled={action.busy}>
            Save
          </button>
          <button type="button" onClick={close}>
            Cancel
          </button>
          <button type="button" className="danger last" onClick={() => setRemoving(true)}>
            Remove…
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/** A value typed in a form is cleared, whether it was taken or refused. */
function clearValue(form: HTMLFormElement) {
  form.querySelectorAll<HTMLInputElement>("input[type=password]").forEach((input) => {
    input.value = "";
  });
}
