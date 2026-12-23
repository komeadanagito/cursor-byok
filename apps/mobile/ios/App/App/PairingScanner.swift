//! Reads a pairing QR code or accepts a pasted link when the camera is unavailable.
import AVFoundation
import UIKit
import VisionKit

@available(iOS 16.0, *)
private final class QRScanner: UIViewController, DataScannerViewControllerDelegate {
    let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])])
    var onResult: ((String?) -> Void)?

    override func viewDidLoad() {
        super.viewDidLoad()
        scanner.delegate = self
        addChild(scanner)
        scanner.view.frame = view.bounds
        scanner.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(scanner.view)
        scanner.didMove(toParent: self)
        let paste = UIButton(type: .system)
        paste.configuration = .filled()
        paste.setTitle(NSLocalizedString("Paste pairing link", comment: ""), for: .normal)
        paste.addTarget(self, action: #selector(switchToLinkInput), for: .touchUpInside)
        paste.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(paste)
        NSLayoutConstraint.activate([
            paste.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 12),
            paste.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -12),
        ])
    }

    @objc private func switchToLinkInput() {
        finish(nil)
    }

    func dataScanner(_ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
        for case let .barcode(code) in addedItems {
            if let text = code.payloadStringValue {
                finish(text)
                return
            }
        }
    }

    func dataScanner(_ dataScanner: DataScannerViewController, becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
        finish(nil)
    }

    func finish(_ text: String?) {
        guard let result = onResult else { return }
        onResult = nil
        scanner.stopScanning()
        dismiss(animated: true) { result(text) }
    }
}

@MainActor
enum PairingScanner {
    static func present(from presenter: UIViewController, completion: @escaping (String?) -> Void) {
        guard #available(iOS 16.0, *), DataScannerViewController.isSupported else {
            pasteLink(from: presenter, completion: completion)
            return
        }
        if AVCaptureDevice.authorizationStatus(for: .video) == .notDetermined {
            AVCaptureDevice.requestAccess(for: .video) { _ in
                DispatchQueue.main.async { present(from: presenter, completion: completion) }
            }
            return
        }
        guard DataScannerViewController.isAvailable else {
            pasteLink(from: presenter, completion: completion)
            return
        }

        // VisionKit owns camera lifecycle and barcode recognition.
        let scanner = QRScanner()
        scanner.modalPresentationStyle = .fullScreen
        scanner.onResult = { text in
            if let text { completion(text) }
            else { pasteLink(from: presenter, completion: completion) }
        }
        presenter.present(scanner, animated: true) {
            do { try scanner.scanner.startScanning() }
            catch { scanner.finish(nil) }
        }
    }

    private static func pasteLink(from presenter: UIViewController, completion: @escaping (String?) -> Void) {
        let alert = UIAlertController(
            title: NSLocalizedString("Paste pairing link", comment: ""),
            message: nil,
            preferredStyle: .alert
        )
        alert.addTextField { field in
            field.keyboardType = .URL
            field.autocapitalizationType = .none
            field.autocorrectionType = .no
        }
        alert.addAction(UIAlertAction(title: NSLocalizedString("Cancel", comment: ""), style: .cancel) { _ in
            completion(nil)
        })
        alert.addAction(UIAlertAction(title: NSLocalizedString("Connect", comment: ""), style: .default) { [weak alert] _ in
            completion(alert?.textFields?.first?.text)
        })
        presenter.present(alert, animated: true)
    }
}
