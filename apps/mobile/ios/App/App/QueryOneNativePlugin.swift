//! Connects the shared mobile UI to iOS secure storage, QR scanning and deep links.
import Capacitor
import Security
import UIKit

@objc(QueryOneNativePlugin)
final class QueryOneNativePlugin: CAPPlugin, CAPBridgedPlugin {
    let identifier = "QueryOneNativePlugin"
    let jsName = "QueryOneNative"
    let pluginMethods = ["secureGet", "secureSet", "secureRemove", "scanQrCode", "getInitialDeepLink"]
        .compactMap { CAPPluginMethod(name: $0, returnType: CAPPluginReturnPromise) }

    private var initialLinkRead = false

    override func load() {
        NotificationCenter.default.addObserver(
            self, selector: #selector(openURL(_:)), name: .capacitorOpenURL, object: nil
        )
    }

    @objc private func openURL(_ notification: Notification) {
        guard let data = notification.object as? [String: Any],
              let url = data["url"] as? URL,
              hasListeners("deepLink") else { return }
        initialLinkRead = true
        notifyListeners("deepLink", data: ["url": url.absoluteString])
    }

    @objc func getInitialDeepLink(_ call: CAPPluginCall) {
        DispatchQueue.main.async {
            let url = self.initialLinkRead ? nil : ApplicationDelegateProxy.shared.lastURL
            self.initialLinkRead = true
            call.resolve(["url": url?.absoluteString as Any? ?? NSNull()])
        }
    }

    @objc func secureGet(_ call: CAPPluginCall) {
        guard var query = keychainQuery(call) else { return }
        query[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            call.resolve(["value": NSNull()])
        } else if status == errSecSuccess, let data = result as? Data,
                  let value = String(data: data, encoding: .utf8) {
            call.resolve(["value": value])
        } else {
            call.reject("Could not read QueryOne Keychain item (status \(status))")
        }
    }

    @objc func secureSet(_ call: CAPPluginCall) {
        guard var query = keychainQuery(call) else { return }
        guard let value = call.getString("value") else {
            call.reject("QueryOne Keychain value is required")
            return
        }
        let data = Data(value.utf8)
        let attributes = [kSecValueData as String: data]
        var status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            query[kSecValueData as String] = data
            query[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
            status = SecItemAdd(query as CFDictionary, nil)
        }
        finishKeychainWrite(status, call)
    }

    @objc func secureRemove(_ call: CAPPluginCall) {
        guard let query = keychainQuery(call) else { return }
        let status = SecItemDelete(query as CFDictionary)
        finishKeychainWrite(status == errSecItemNotFound ? errSecSuccess : status, call)
    }

    private func keychainQuery(_ call: CAPPluginCall) -> [String: Any]? {
        guard let key = call.getString("key"), !key.isEmpty else {
            call.reject("QueryOne Keychain key is required")
            return nil
        }
        return [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "com.queryone.remote",
            kSecAttrAccount as String: key,
        ]
    }

    private func finishKeychainWrite(_ status: OSStatus, _ call: CAPPluginCall) {
        if status == errSecSuccess {
            call.resolve()
        } else {
            call.reject("Could not update QueryOne Keychain item (status \(status))")
        }
    }

    @objc func scanQrCode(_ call: CAPPluginCall) {
        DispatchQueue.main.async {
            guard let presenter = self.bridge?.viewController, presenter.presentedViewController == nil else {
                call.resolve(["text": NSNull()])
                return
            }
            PairingScanner.present(from: presenter) { code in
                call.resolve(["text": code as Any? ?? NSNull()])
            }
        }
    }
}
