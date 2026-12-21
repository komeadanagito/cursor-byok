import type { CapacitorConfig } from "@capacitor/cli";

const config: CapacitorConfig = {
  appId: "com.queryone.remote",
  appName: "QueryOne Remote",
  webDir: "../remote-web/dist-mobile",
  server: {
    androidScheme: "https",
    hostname: "app.queryone.local",
    cleartext: true,
  },
  android: {
    allowMixedContent: true,
  },
};

export default config;
