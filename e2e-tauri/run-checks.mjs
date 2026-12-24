import { spawnSync } from "node:child_process";

// Runs every check even when one fails, so that one run shows every failure.
// `npm test` does this with a shell loop, which cmd.exe on Windows cannot run.
const checks = ["wdio run wdio.conf.ts", "npm run test:e2e:authority"];

const failed = checks.filter(
  (check) => spawnSync(check, { shell: true, stdio: "inherit" }).status !== 0,
);
if (failed.length > 0) {
  console.error(`Failed checks: ${failed.join(", ")}`);
  process.exitCode = 1;
}
