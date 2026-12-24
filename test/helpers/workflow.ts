import { expect } from "vitest";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";

interface WorkflowStep {
  id?: string;
  name?: string;
  if?: string;
  uses?: string;
  run?: string;
  "working-directory"?: string;
  env?: Record<string, string>;
  with?: Record<string, string | number | boolean>;
}

export interface ReleaseWorkflow {
  on: {
    push?: { tags?: string[]; paths?: string[] };
    pull_request?: { paths?: string[] };
    schedule?: unknown;
    workflow_dispatch?: unknown;
  };
  jobs: Record<
    string,
    {
      name?: string;
      if?: string;
      needs?: string[];
      "runs-on"?: string;
      permissions?: Record<string, string>;
      steps: WorkflowStep[];
    }
  >;
}

export function namedStep(workflow: ReleaseWorkflow, job: string, name: string): WorkflowStep {
  const step = workflow.jobs[job]?.steps.find((candidate) => candidate.name === name);
  expect(step, `${job} step ${name}`).toBeDefined();
  return step!;
}

/** Runs a shell script with stand-in executables first on PATH, as npm and CI do. */
export function runShell(
  script: string,
  executables: Record<string, string>,
  env: Record<string, string> = {},
) {
  const bin = mkdtempSync(join(tmpdir(), "package-scripts-"));
  try {
    for (const [name, body] of Object.entries(executables)) {
      writeFileSync(join(bin, name), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
    }
    const result = spawnSync("bash", ["-e", "-c", script], {
      encoding: "utf8",
      env: { ...process.env, ...env, PATH: `${bin}${delimiter}${process.env.PATH}` },
    });
    return { status: result.status, output: result.stdout + result.stderr };
  } finally {
    rmSync(bin, { recursive: true, force: true });
  }
}
