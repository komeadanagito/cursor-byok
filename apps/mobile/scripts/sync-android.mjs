#!/usr/bin/env node
// Builds the mobile bundle of apps/remote-web and syncs it into the Android Capacitor shell.
import { execFileSync } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const mobileDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const remoteWebDir = resolve(mobileDir, "..", "remote-web");

execFileSync("npm", ["run", "build"], {
  cwd: remoteWebDir,
  env: { ...process.env, VITE_MOBILE: "1" },
  stdio: "inherit",
});

execFileSync("npx", ["cap", "sync", "android"], {
  cwd: mobileDir,
  stdio: "inherit",
});
