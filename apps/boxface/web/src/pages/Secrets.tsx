import { type FormEvent } from "react";

import { api, type Scope, type SecretView } from "../api";
import { Pending, reason, useStatus, when } from "../ui";
import { useLoad } from "../useLoad";

/** The scope a form chose: every program, or only the commands typed, such as `gh git`. */
function chosen(form: FormData): Scope {
  if (form.get("given") === "everywhere") return "everywhere";
  const commands = String(form.get("commands") ?? "")
    .split(/\s+/)
    .filter((command) => command !== "");
  return { only: commands };
}

function described(scope: Scope): string {
  return scope === "everywhere" ? "Every program" : `Only ${scope.only.join(" ")}`;
}

type Submit = (change: (form: FormData) => Promise<string>) => (event: FormEvent<HTMLFormElement>) => Promise<void>;

/**
 * The caller's secrets. A value is sent to make a secret or replace one, and never shown: the API
 * doesn't return it.
 */
export function Secrets() {
  const [secrets, reload] = useLoad(api.secrets);
  const say = useStatus();

  /** Runs a form's change. A value typed in the form is cleared, whether it was taken or refused. */
  const submit: Submit = (change) => async (event) => {
    event.preventDefault();
    const element = event.currentTarget;
    say(null);
    try {
      const done = await change(new FormData(element));
      element.reset();
      say({ kind: "ok", text: done });
      reload();
    } catch (error) {
      element.querySelectorAll<HTMLInputElement>("input[type=password]").forEach((input) => {
        input.value = "";
      });
      say({ kind: "error", text: reason(error) });
    }
  };

  return (
    <>
      <h1>Secrets</h1>
      <p className="lead">
        Each secret is an environment variable, such as <code>GH_TOKEN</code>, given to programs in your running
        environments. Its value is sealed as it is saved and never shown again. Give it to every program, or only to
        the commands you name: a secret only for <code>gh</code> is in <code>gh</code>'s environment, not your
        shell's.
      </p>

      <form
        className="card stack"
        autoComplete="off"
        onSubmit={submit(async (form) => {
          const variable = String(form.get("variable"));
          await api.createSecret(variable, String(form.get("value")), chosen(form));
          return `Saved ${variable}.`;
        })}
      >
        <h2>New secret</h2>
        <label>
          Variable
          <input
            name="variable"
            required
            maxLength={128}
            pattern="[A-Z_][A-Z0-9_]*"
            spellCheck={false}
            placeholder="GH_TOKEN"
          />
        </label>
        <label>
          Value <input type="password" name="value" required maxLength={8192} />
        </label>
        <Given everywhere={undefined} commands="" label="" />
        <div className="buttons">
          <button className="primary">Save</button>
        </div>
      </form>

      <h2>Saved</h2>
      <Pending loaded={secrets} />
      {secrets.state === "loaded" && secrets.value.length === 0 && <p className="muted">None yet.</p>}
      {secrets.state === "loaded" &&
        secrets.value.map((secret) => <Saved key={secret.variable} secret={secret} submit={submit} />)}
    </>
  );
}

function Saved({ secret, submit }: { secret: SecretView; submit: Submit }) {
  const { variable, scope } = secret;
  return (
    <article className="card stack" id={variable}>
      <div>
        <h3 className="mono">{variable}</h3>
        <p className="muted">
          {described(scope)} · updated {when(secret.updated_at)}
        </p>
      </div>
      <form
        className="inline-form"
        autoComplete="off"
        onSubmit={submit(async (form) => {
          await api.replaceValue(variable, String(form.get("value")));
          return `Replaced ${variable}'s value.`;
        })}
      >
        <input
          type="password"
          name="value"
          required
          maxLength={8192}
          aria-label={`New value for ${variable}`}
          placeholder="New value"
        />
        <button>Replace the value</button>
      </form>
      <form
        className="stack"
        onSubmit={submit(async (form) => {
          await api.scopeSecret(variable, chosen(form));
          return `Changed who gets ${variable}.`;
        })}
      >
        <Given
          everywhere={scope === "everywhere"}
          commands={scope === "everywhere" ? "" : scope.only.join(" ")}
          label={` for ${variable}`}
        />
        <div className="buttons">
          <button>Save who gets it</button>
        </div>
      </form>
      <form
        className="inline-form"
        onSubmit={submit(async () => {
          await api.removeSecret(variable);
          return `Removed ${variable}.`;
        })}
      >
        <label className="inline">
          <input type="checkbox" name="confirm" required /> Remove {variable} and its value
        </label>
        <button className="danger">Remove</button>
      </form>
    </article>
  );
}

/** The choice of who gets a secret; `everywhere` undefined when nothing is chosen yet. */
function Given({ everywhere, commands, label }: { everywhere: boolean | undefined; commands: string; label: string }) {
  return (
    <fieldset className="choices">
      <legend>Who gets it</legend>
      <label className="inline">
        <input type="radio" name="given" value="everywhere" required defaultChecked={everywhere === true} /> Every
        program
      </label>
      <label className="inline">
        <input type="radio" name="given" value="only" defaultChecked={everywhere === false} /> Only these commands
      </label>
      <input
        name="commands"
        defaultValue={commands}
        spellCheck={false}
        placeholder="gh git"
        aria-label={`Commands${label}`}
      />
    </fieldset>
  );
}
