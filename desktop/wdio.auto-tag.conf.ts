
if (!process.env.SOUNDROBE_SMOKE_MANIFEST || !process.env.SOUNDROBE_SMOKE_BINARY) {
  throw new Error("Use npm run test:e2e:auto-tag; the runner supplies disposable fixtures and network isolation");
}
const binary = process.env.SOUNDROBE_SMOKE_BINARY;
const capability = {browserName: "tauri", "tauri:options": {application: binary}};
export const config: WebdriverIO.Config = {
  runner: "local",
  specs: ["./e2e-tauri/auto-tag-smoke.spec.ts"],
  maxInstances: 1,
  services: [["@wdio/tauri-service", {appBinaryPath: binary, driverProvider: "embedded", captureBackendLogs: true, captureFrontendLogs: true}]],
  capabilities: [capability],
  logLevel: "warn",
  bail: 1,
  waitforTimeout: 15_000,
  connectionRetryTimeout: 60_000,
  connectionRetryCount: 0,
  framework: "mocha",
  reporters: ["spec"],
  mochaOpts: {ui: "bdd", bail: true, timeout: 120_000},
};
