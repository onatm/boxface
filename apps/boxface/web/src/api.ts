// The API's JSON, as boxface-api's wire module says it, and a client for its routes.

export type Authority = "owner" | "admin";

export type Via = { kind: "host" } | { kind: "network"; network: string; login: string };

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

export type DesiredState = "running" | "stopped" | "deleted";

export type StopCause = { cause: "vm_lost" } | { cause: "out_of_memory" } | { cause: "start_failed"; message: string };

export type ObservedState =
  | { state: "pending" | "starting" | "running" | "stopping" | "deleting" | "deleted" }
  | { state: "stopped"; cause: StopCause | null }
  | { state: "error"; message: string };

export interface EnvironmentView {
  id: string;
  owner: string;
  name: string;
  image: string;
  profile: string | null;
  vcpus: number;
  memory_mib: number;
  disk: { id: string; size_gib: number; retention: "attached" | "retained" | "purged" };
  desired: DesiredState;
  observed: ObservedState;
  role: "use" | "manage";
  created_at: string;
  updated_at: string;
}

export type Step =
  | "create_disk"
  | "create_network"
  | "start_vm"
  | "wait_ready"
  | "stop_vm"
  | "remove_network"
  | "purge_disk";

export type OperationError =
  | { failure: "step"; step: Step; message: string }
  | { failure: "internal"; message: string };

export type OperationState =
  | { state: "queued" | "running" | "succeeded" }
  | { state: "failed"; error: OperationError };

export type OperationKind =
  | { kind: "create" | "start" | "stop" }
  | { kind: "delete"; disk: Disposal };

export type Disposal = "retain" | "purge";

export type OperationView = {
  id: string;
  environment: string;
  created_at: string;
  updated_at: string;
} & OperationKind &
  OperationState;

export interface StepDone {
  number: number;
  step: Step;
}

export interface CreateEnvironment {
  name: string;
  template?: string;
  image?: string;
  /** A profile's name, or `null` for none; left out, the template's. */
  profile?: string | null;
  vcpus?: number;
  memory_mib?: number;
  disk_gib?: number;
}

export interface ImageView {
  id: string;
  created_at: string;
  aliases: string[];
}

export interface StagedImageView {
  source: string;
  bytes: number;
}

export interface TemplateView {
  name: string;
  image?: string;
  vcpus?: number;
  memory_mib?: number;
  disk_gib?: number;
  /** A profile's name, or `null` for none; absent when the template doesn't say. */
  profile?: string | null;
}

export type Home = { packages: string[] } | { module: string };

export interface ProfileSpec {
  home: Home;
  unfree: "refused" | "allowed";
  dotfiles?: { repository: string; reference?: string };
}

export type BuildView =
  | { state: "pending"; waiting?: string }
  | { state: "building" | "pruned" }
  | { state: "ready"; closure_mib: number; dotfiles_commit: string | null; log_tail: string }
  | { state: "failed"; error: string; log_tail: string; dotfiles_commit: string | null };

export interface RevisionView {
  number: number;
  spec: ProfileSpec;
  drive: string;
  build: BuildView;
  created_at: string;
  updated_at: string;
}

export interface ProfileView {
  name: string;
  created_at: string;
  latest: RevisionView;
}

export interface ProfileHistory {
  name: string;
  created_at: string;
  revisions: RevisionView[];
}

export interface StorageView {
  total: number;
  free: number;
  images: number;
  profile_drives: number;
  build_caches: number;
  data_disks: number;
  /** What the data disks may come to take; absent from an older worker. */
  data_disks_full?: number;
  /** The largest data disk that could be made now; absent from an older worker. */
  largest_disk?: number;
}

/** A disk kept when its environment was deleted: deleting that again, purging, removes it. */
export interface RetainedDiskView {
  environment: string;
  name: string;
  size_gib: number;
  deleted_at: string;
}

/** Bytes, but for `vms`, the environments running. */
export interface MemoryView {
  total: number;
  free: number;
  available: number;
  reserve: number;
  overhead: number;
  vms: number;
  vms_promised: number;
  builds_promised: number;
}

export interface LimitsView {
  environments?: number;
  vcpus?: number;
  memory_mib?: number;
  disk_gib?: number;
}

export interface Capabilities {
  version: string;
  limits: LimitsView;
}

/** What is in use across every owner, counted as the limits count it. */
export interface UsageView extends Required<LimitsView> {
  /** The most memory an environment may have to start now; absent if the worker can't say. */
  largest_start_mib?: number;
}

export interface TerminalView {
  name: string;
  pid: number;
  argv: string[];
  started_at: string;
  clients: number;
  size: { rows: number; cols: number };
}

export interface ListeningPortView {
  port: number;
  address: string;
  pid?: number | null;
  program?: string | null;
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
  const headers: Record<string, string> = { Accept: "application/json" };
  const init: RequestInit = { method, headers };
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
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

const path = (...parts: string[]) => parts.map(encodeURIComponent).join("/");

export const api = {
  caller: () => call<CallerView>("GET", "/v1/caller"),
  access: () => call<AccessView>("GET", "/v1/access"),
  capabilities: () => call<Capabilities>("GET", "/v1/capabilities"),
  usage: () => call<UsageView>("GET", "/v1/usage"),
  storage: () => call<StorageView>("GET", "/v1/storage"),
  memory: () => call<MemoryView>("GET", "/v1/memory"),
  disks: () => call<RetainedDiskView[]>("GET", "/v1/disks"),
  clearBuildCache: () => call<void>("DELETE", "/v1/storage/build-cache"),

  environments: () => call<EnvironmentView[]>("GET", "/v1/environments"),
  create: (body: CreateEnvironment) => call<OperationView>("POST", "/v1/environments", body),
  start: (id: string) => call<OperationView>("POST", `/v1/environments/${path(id)}/start`),
  stop: (id: string) => call<OperationView>("POST", `/v1/environments/${path(id)}/stop`),
  remove: (id: string, disk: Disposal) =>
    call<OperationView>("DELETE", `/v1/environments/${path(id)}?disk=${disk}`),
  operation: (id: string) => call<OperationView>("GET", `/v1/operations/${path(id)}`),
  terminals: (id: string) => call<TerminalView[]>("GET", `/v1/environments/${path(id)}/terminals`),
  closeTerminal: (id: string, name: string) =>
    call<void>("DELETE", `/v1/environments/${path(id)}/terminals/${path(name)}`),
  ports: (id: string) => call<ListeningPortView[]>("GET", `/v1/environments/${path(id)}/ports`),

  images: () => call<ImageView[]>("GET", "/v1/images"),
  staged: () => call<StagedImageView[]>("GET", "/v1/images/staged"),
  importImage: (source: string) => call<ImageView>("POST", "/v1/images", { source }),
  removeImage: (id: string) => call<void>("DELETE", `/v1/images/${path(id)}`),
  pointAlias: (name: string, image: string) =>
    call<void>("PUT", `/v1/image-aliases/${path(name)}`, { image }),

  templates: () => call<TemplateView[]>("GET", "/v1/templates"),
  saveTemplate: (name: string, template: Omit<TemplateView, "name">) =>
    call<TemplateView>("PUT", `/v1/templates/${path(name)}`, template),

  profiles: () => call<ProfileView[]>("GET", "/v1/profiles"),
  profile: (name: string) => call<ProfileHistory>("GET", `/v1/profiles/${path(name)}`),
  saveProfile: (name: string, spec: ProfileSpec) =>
    call<RevisionView>("PUT", `/v1/profiles/${path(name)}`, spec),
  removeProfile: (name: string) => call<void>("DELETE", `/v1/profiles/${path(name)}`),

  secrets: () => call<SecretView[]>("GET", "/v1/secrets"),
  createSecret: (variable: string, value: string, scope: Scope) =>
    call<SecretView>("POST", "/v1/secrets", { variable, value, scope }),
  replaceValue: (variable: string, value: string) =>
    call<SecretView>("PUT", `/v1/secrets/${path(variable)}/value`, { value }),
  scopeSecret: (variable: string, scope: Scope) =>
    call<SecretView>("PUT", `/v1/secrets/${path(variable)}/scope`, { scope }),
  removeSecret: (variable: string) => call<void>("DELETE", `/v1/secrets/${path(variable)}`),
};

/**
 * Follows an operation's steps until it ends, calling `step` with each one done, and returns it
 * as it ended. The events say each step once, and the server resends those after the last seen
 * when the stream is opened again.
 */
export function follow(operation: OperationView, step: (done: StepDone) => void): Promise<OperationView> {
  return new Promise((resolve, reject) => {
    const events = new EventSource(`/v1/operations/${path(operation.id)}/events`);
    events.addEventListener("step", (event) => step(JSON.parse((event as MessageEvent<string>).data) as StepDone));
    events.addEventListener("finished", (event) => {
      events.close();
      resolve(JSON.parse((event as MessageEvent<string>).data) as OperationView);
    });
    events.onerror = () => {
      // The browser reconnects by itself; once it gives up, ask for the operation as it is.
      if (events.readyState === EventSource.CLOSED) {
        api.operation(operation.id).then(resolve, reject);
      }
    };
  });
}
