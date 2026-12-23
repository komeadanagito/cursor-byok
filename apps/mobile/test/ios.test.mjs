//! Verifies the iOS shell can package the mobile web app and accept pairing links.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

test("iOS can sync the mobile web bundle into the QueryOne app", () => {
  const pkg = JSON.parse(read("package.json"));
  assert.ok(pkg.dependencies["@capacitor/ios"]);
  assert.match(pkg.scripts["sync:ios"], /build:web.*cap sync ios/);
  assert.match(read("ios/App/App.xcodeproj/project.pbxproj"), /PRODUCT_BUNDLE_IDENTIFIER = com.queryone.remote;/);
});

test("iOS uses the relay-approved origin and accepts QueryOne deep links", () => {
  assert.match(read("capacitor.config.ts"), /iosScheme: "capacitor"/);
  assert.match(read("ios/App/App/Info.plist"), /<key>CFBundleURLSchemes<\/key>\s*<array>\s*<string>queryone<\/string>/);
});
