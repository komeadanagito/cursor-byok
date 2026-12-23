# QueryOne Remote for iOS

The Capacitor shell bundles the mobile build of `apps/remote-web` and uses
the existing relay account and pairing flows. The app opens
`queryone://m/<machine-id>/s/<session-id>` links and stores account
credentials in Keychain. On devices without VisionKit scanning, the
pairing control opens a link input.

From the repository root:

```sh
npm --prefix apps/remote-web ci
npm --prefix apps/mobile ci
npm --prefix apps/mobile run test:ios
npm --prefix apps/mobile run build:ios
```

With Xcode and the iOS Simulator SDK installed, the build writes
`apps/mobile/ios/DerivedData/Build/Products/Release-iphonesimulator/App.app`.
For a device build, run `npm --prefix apps/mobile run sync:ios`, open
`App/App.xcodeproj` in Xcode, select a signing team for
`com.queryone.remote`, and run on the device. To distribute an IPA,
archive using a device destination and export with the team's provisioning.

On a device, verify account login, QR pairing, session opening, reconnect
after relaunch, and deep links with the app running and terminated.
