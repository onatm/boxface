// The API's JSON, as boxface-api's wire module says it, and a client for the routes this app uses.

export type Authority = "owner" | "admin";

export type Via =
  | { kind: "host" }
  | { kind: "network"; network: string; login: string };

export interface CallerView {
  owner: string;
  authority: Authority;
  via: Via;
}

export interface StepView {
  text: string;
  command?: string;
}

export interface WayView {
  name: string;
  state: string;
  url?: string;
  steps: StepView[];
}

export interface AccessView {
  ways: WayView[];
}

/** Who gets a secret: every program, or only the commands named. */
export type Scope = "everywhere" | { only: string[] };

export interface SecretView {
  variable: string;
  scope: Scope;
  created_at: string;
  updated_at: string;
}

export interface ApiErrorBody {
  error: { code: string; message: string; retryable: boolean };
}

/** An answer the API refused, with its code and message. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const init: RequestInit = { method, headers: { Accept: "application/json" } };
  if (body !== undefined) {
    init.headers = { ...init.headers, "Content-Type": "application/json" };
    init.body = JSON.stringify(body);
  }
  const response = await fetch(path, init);
  if (!response.ok) {
    const failed = (await response.json().catch(() => null)) as ApiErrorBody | null;
    throw new ApiError(
      response.status,
      failed?.error.code ?? "unknown",
      failed?.error.message ?? `${response.status} ${response.statusText}`,
    );
  }
  return response.status === 204 ? (undefined as T) : ((await response.json()) as T);
}

const secret = (variable: string) => `/v1/secrets/${encodeURIComponent(variable)}`;

export const api = {
  caller: () => call<CallerView>("GET", "/v1/caller"),
  access: () => call<AccessView>("GET", "/v1/access"),
  secrets: () => call<SecretView[]>("GET", "/v1/secrets"),
  createSecret: (variable: string, value: string, scope: Scope) =>
    call<SecretView>("POST", "/v1/secrets", { variable, value, scope }),
  replaceValue: (variable: string, value: string) =>
    call<SecretView>("PUT", `${secret(variable)}/value`, { value }),
  scopeSecret: (variable: string, scope: Scope) =>
    call<SecretView>("PUT", `${secret(variable)}/scope`, { scope }),
  removeSecret: (variable: string) => call<void>("DELETE", secret(variable)),
};
