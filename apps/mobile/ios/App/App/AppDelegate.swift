//! Forwards QueryOne deep links to Capacitor.
import Capacitor
import UIKit

@main
class AppDelegate: UIResponder, UIApplicationDelegate {
    var window: UIWindow?

    func application(
        _ app: UIApplication,
        open url: URL,
        options: [UIApplication.OpenURLOptionsKey: Any] = [:]
    ) -> Bool {
        guard url.scheme == "queryone" else { return false }
        return ApplicationDelegateProxy.shared.application(app, open: url, options: options)
    }
}
