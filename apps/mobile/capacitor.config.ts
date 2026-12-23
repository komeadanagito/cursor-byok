import type { CapacitorConfig } from "@capacitor/cli";

const config: CapacitorConfig = {
  appId: "com.queryone.remote",
  appName: "QueryOne Remote",
  webDir: "../remote-web/dist-mobile",
  server: {
    androidScheme: "https",
    iosScheme: "capacitor",
    hostname: process.env.QUERYONE_IOS === "1" ? "localhost" : "app.queryone.local",
    cleartext: true,
  },
  android: {
    allowMixedContent: true,
  },
};

export default config;
