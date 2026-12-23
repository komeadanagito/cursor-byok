//! Registers the QueryOne bridge before loading the mobile web app.
import Capacitor

final class RemoteViewController: CAPBridgeViewController {
    override func capacitorDidLoad() {
        bridge?.registerPluginInstance(QueryOneNativePlugin())
    }
}
