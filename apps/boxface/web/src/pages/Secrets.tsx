import { type FormEvent, useState } from "react";

import { api, type Scope, type SecretView } from "../api";
import { useLoad } from "../useLoad";

/** What was last done, or refused, said above the forms. */
type Said = { kind: "notice" | "error"; text: string } | null;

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

function updated(at: string): string {
  return new Date(at).toISOString().slice(0, 16).replace("T", " ") + " UTC";
}

/**
 * The caller's secrets. A value is sent to make a secret or replace one, and never shown: the API
 * doesn't return it.
 */
export function Secrets() {
  const [secrets, reload] = useLoad(api.secrets);
  const [said, setSaid] = useState<Said>(null);

  /** Runs a form's change; on success the form is cleared, which drops any value typed in it. */
  const submit =
    (change: (form: FormData) => Promise<string>) => async (event: FormEvent<HTMLFormElement>) => {
      event.preventDefault();
      const element = event.currentTarget;
      try {
        const notice = await change(new FormData(element));
        element.reset();
        setSaid({ kind: "notice", text: notice });
        reload();
      } catch (error) {
        // The value stays out of what is shown: only the API's message is.
        element.querySelectorAll<HTMLInputElement>("input[type=password]").forEach((input) => {
          input.value = "";
        });
        setSaid({ kind: "error", text: error instanceof Error ? error.message : String(error) });
      }
    };

  return (
    <>
      <h1>Secrets</h1>
      {said && (
        <p className={said.kind} role={said.kind === "error" ? "alert" : "status"}>
          {said.text}
        </p>
      )}
      <p className="lead">
        Each secret is an environment variable, such as <code>GH_TOKEN</code>, given to programs in your
        running environments. Its value is sealed as it is saved and never shown again. Give it to every
        program, or only to the commands you name: a secret only for <code>gh</code> is in{" "}
        <code>gh</code>'s environment, not your shell's.
      </p>

      <section>
        <h2>New secret</h2>
        <form
          autoComplete="off"
          onSubmit={submit(async (form) => {
            const variable = String(form.get("variable"));
            await api.createSecret(variable, String(form.get("value")), chosen(form));
            return `Saved ${variable}.`;
          })}
        >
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
          <button>Save</button>
        </form>
      </section>

      <section>
        <h2>Saved</h2>
        {secrets.state === "loading" && <p className="empty">Loading…</p>}
        {secrets.state === "failed" && (
          <p className="error" role="alert">
            {secrets.error.message}
          </p>
        )}
        {secrets.state === "loaded" && secrets.value.length === 0 && <p className="empty">None yet.</p>}
        {secrets.state === "loaded" &&
          secrets.value.map((secret) => <Saved key={secret.variable} secret={secret} submit={submit} />)}
      </section>
    </>
  );
}

type Submit = (
  change: (form: FormData) => Promise<string>,
) => (event: FormEvent<HTMLFormElement>) => Promise<void>;

function Saved({ secret, submit }: { secret: SecretView; submit: Submit }) {
  const { variable, scope } = secret;
  return (
    <article id={variable}>
      <h3>{variable}</h3>
      <p className="meta">
        {described(scope)} · updated {updated(secret.updated_at)}
      </p>
      <form
        className="row"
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
        <button>Save who gets it</button>
      </form>
      <form
        className="row"
        onSubmit={submit(async () => {
          await api.removeSecret(variable);
          return `Removed ${variable}.`;
        })}
      >
        <label className="confirm">
          <input type="checkbox" name="confirm" required /> Remove {variable} and its value
        </label>
        <button className="danger">Remove</button>
      </form>
    </article>
  );
}

/** The choice of who gets a secret; `everywhere` undefined when nothing is chosen yet. */
function Given({
  everywhere,
  commands,
  label,
}: {
  everywhere: boolean | undefined;
  commands: string;
  label: string;
}) {
  return (
    <fieldset>
      <legend>Who gets it</legend>
      <label className="choice">
        <input type="radio" name="given" value="everywhere" required defaultChecked={everywhere === true} />{" "}
        Every program
      </label>
      <label className="choice">
        <input type="radio" name="given" value="only" defaultChecked={everywhere === false} /> Only these
        commands
        <input
          name="commands"
          defaultValue={commands}
          spellCheck={false}
          placeholder="gh git"
          aria-label={`Commands${label}`}
        />
      </label>
    </fieldset>
  );
}
