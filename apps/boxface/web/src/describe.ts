// What the API's state means, in words a person reads: shared by the pages that show it.

import type {
  EnvironmentView,
  OperationView,
  ProfileHistory,
  ProfileSpec,
  RevisionView,
  Step,
  TemplateView,
} from "./api";
import type { Tone } from "./ui";

export const STEPS: Record<Step, string> = {
  create_disk: "Making the data disk",
  create_network: "Setting up the network",
  start_vm: "Starting the VM",
  wait_ready: "Waiting for the guest agent",
  stop_vm: "Stopping the VM",
  remove_network: "Removing the network",
  purge_disk: "Purging the data disk",
};

/** The steps an operation runs, in order, as the server plans them. */
export function stepsOf(operation: OperationView): Step[] {
  switch (operation.kind) {
    case "create":
      return ["create_disk", "create_network", "start_vm", "wait_ready"];
    case "start":
      return ["create_network", "start_vm", "wait_ready"];
    case "stop":
      return ["stop_vm", "remove_network"];
    case "delete":
      return operation.disk === "purge" ? ["stop_vm", "remove_network", "purge_disk"] : ["stop_vm", "remove_network"];
  }
}

/** States an environment passes through on its way somewhere: a page reloads while one is in them. */
export const MOVING = new Set(["pending", "starting", "stopping", "deleting"]);

/**
 * An environment's state: how its name's sentence ends, as in "dev is running", a word or two for
 * a list, a line saying what it means or what to do, and a tone.
 */
export function stateOf(environment: EnvironmentView): { is: string; short: string; detail: string; tone: Tone } {
  const observed = environment.observed;
  switch (observed.state) {
    case "running":
      return { is: "is running", short: "Running", detail: "", tone: "ok" };
    case "pending":
      return { is: "is waiting to be made", short: "Waiting", detail: "", tone: "moving" };
    case "starting":
      return { is: "is starting", short: "Starting", detail: "", tone: "moving" };
    case "stopping":
      return { is: "is stopping", short: "Stopping", detail: "", tone: "moving" };
    case "deleting":
      return { is: "is being deleted", short: "Deleting", detail: "", tone: "moving" };
    case "deleted":
      return { is: "is deleted", short: "Deleted", detail: "", tone: "idle" };
    case "error":
      return {
        is: "failed",
        short: "Failed",
        detail: `${observed.message.replace(/\.?$/, ".")} Start it again, or delete it.`,
        tone: "bad",
      };
    case "stopped":
      switch (observed.cause?.cause) {
        case "vm_lost":
          return { is: "lost its VM", short: "VM lost", detail: "Its disk is safe: start it again.", tone: "bad" };
        case "out_of_memory":
          return {
            is: "ran out of memory",
            short: "Out of memory",
            detail: "The host ran short and stopped its VM. Its disk is safe: stop another environment, or start it again.",
            tone: "bad",
          };
        case "start_failed":
          return { is: "failed to start", short: "Failed to start", detail: observed.cause.message, tone: "bad" };
        default:
          return { is: "is stopped", short: "Stopped", detail: "", tone: "idle" };
      }
  }
}

export function canStart(environment: EnvironmentView): boolean {
  return environment.observed.state === "stopped" || environment.observed.state === "error";
}

/** The profile revision behind a drive, and the newest ready revision after it, if any. */
export interface ProfileOf {
  name: string;
  revision: RevisionView | null;
  newer: RevisionView | null;
}

export function profileOf(drive: string | null, histories: ProfileHistory[]): ProfileOf | null {
  if (drive === null) return null;
  for (const history of histories) {
    const revision = history.revisions.find((r) => r.drive === drive);
    if (revision) {
      const newer =
        history.revisions.find((r) => r.number > revision.number && r.build.state === "ready") ?? null;
      return { name: history.name, revision, newer };
    }
  }
  return { name: "a removed profile", revision: null, newer: null };
}

/** The packages a spec lists; none for a Home Manager module, which lists its own. */
export function packagesOf(spec: ProfileSpec): string[] | null {
  return "packages" in spec.home ? spec.home.packages : null;
}

/** What changed from one spec to the next, as `+ go − neovim`; empty when nothing listed did. */
export function changes(from: ProfileSpec | undefined, to: ProfileSpec): string {
  const before = from ? packagesOf(from) : [];
  const after = packagesOf(to);
  if (after === null) return before === null ? "module changed" : "a Home Manager module";
  if (before === null) return after.map((p) => `+ ${p}`).join("  ");
  const added = after.filter((p) => !before.includes(p)).map((p) => `+ ${p}`);
  const removed = before.filter((p) => !after.includes(p)).map((p) => `− ${p}`);
  const listed = [...added, ...removed];
  if (from && from.unfree !== to.unfree) listed.push(to.unfree === "allowed" ? "unfree allowed" : "unfree refused");
  if (from && JSON.stringify(from.dotfiles) !== JSON.stringify(to.dotfiles)) listed.push("dotfiles changed");
  return listed.join("  ");
}

/** The latest revision whose drive is ready: the one a new environment gets. */
export function latestReady(history: ProfileHistory): RevisionView | null {
  return history.revisions.find((r) => r.build.state === "ready") ?? null;
}

export const DEFAULT = "default";

export function defaults(templates: TemplateView[]): TemplateView | undefined {
  return templates.find((t) => t.name === DEFAULT);
}
