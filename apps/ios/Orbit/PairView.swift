import OrbitCore
import SwiftUI
import VisionKit

/// Pairing: scan the QR code the computer shows, open its link, or type
/// its address and code. While the person at the computer decides, both
/// screens show the same six digits to compare.
struct PairView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    /// A link opened from outside or scanned, to confirm.
    var link: PairLink?
    @State private var address = ""
    @State private var code = ""
    @State private var scanning = false

    var body: some View {
        Form {
            if let link {
                Section {
                    LabeledContent("Computer", value: link.address.trimmingPrefix("ws://").split(separator: "#").first.map(String.init) ?? link.address)
                    LabeledContent("Reached over", value: hostRoute(address: link.address).label)
                } header: {
                    Text("Pair with this computer?")
                } footer: {
                    Text("Only pair with a computer you trust: it will run what you ask on it.")
                }
            } else {
                Section {
                    Button {
                        scanning = true
                    } label: {
                        Label("Scan the QR code", systemImage: "qrcode.viewfinder")
                    }
                    .disabled(!DataScannerViewController.isSupported)
                    .accessibilityIdentifier("pair.scan")
                } footer: {
                    Text("On the computer, open Orbit › Settings › Hosts › Share this computer. Scan its code, or type its address and code below.")
                }
                Section("Or type them") {
                    TextField("Address, like 192.168.1.20", text: $address)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                        .textContentType(.URL)
                        .accessibilityIdentifier("pair.address")
                    TextField("Code, like ABCD-EFGH", text: $code)
                        .textInputAutocapitalization(.characters)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("pair.code")
                }
            }
            if let digits = model.pairingDigits {
                Section {
                    Text(digits)
                        .font(.system(size: 44, weight: .semibold, design: .rounded).monospacedDigit())
                        .frame(maxWidth: .infinity)
                        .accessibilityLabel("Number \(digits.map(String.init).joined(separator: " "))")
                        .accessibilityIdentifier("pair.digits")
                } header: {
                    Text("Check the computer shows the same number")
                } footer: {
                    Text("Then allow this phone there. If the numbers differ, deny it on the computer.")
                }
            }
            if let error = model.errorMessage {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.red)
                        .accessibilityIdentifier("pair.error")
                }
            }
            Section {
                Button {
                    submit()
                } label: {
                    if model.isPairing {
                        HStack(spacing: 10) {
                            ProgressView()
                            Text(model.pairingDigits == nil ? "Asking the computer…" : "Waiting for the computer…")
                        }
                    } else {
                        Text("Pair").frame(maxWidth: .infinity)
                    }
                }
                .disabled(model.isPairing || (link == nil && address.trimmingCharacters(in: .whitespaces).isEmpty))
                .accessibilityIdentifier("pair.submit")
            }
        }
        .navigationTitle("Pair a computer")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if link != nil || !model.hosts.isEmpty {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        model.pendingLink = nil
                        dismiss()
                    }
                    .disabled(model.isPairing)
                }
            }
        }
        .sheet(isPresented: $scanning) {
            QRScanner { text in
                scanning = false
                if let scanned = parsePairLink(text: text) {
                    model.pair(addressOrLink: text, code: scanned.code, deviceName: UIDevice.current.name) { ok in
                        if ok { dismiss() }
                    }
                } else {
                    model.errorMessage = "That QR code isn’t an Orbit pairing code."
                }
            }
            .ignoresSafeArea()
        }
        .onDisappear { model.errorMessage = nil }
    }

    private func submit() {
        // A link's address carries the computer's pinned key.
        let (pairWith, pairCode) = link.map { ($0.address, $0.code) } ?? (address, code)
        model.pair(addressOrLink: pairWith, code: pairCode, deviceName: UIDevice.current.name) { ok in
            if ok { dismiss() }
        }
    }
}

extension HostRoute {
    var label: String {
        switch self {
        case .localNetwork: "Local network"
        case .tailscale: "Tailscale"
        case .thisDevice: "This device"
        case .internet: "Internet"
        }
    }

    var symbol: String {
        switch self {
        case .localNetwork: "wifi"
        case .tailscale: "point.3.connected.trianglepath.dotted"
        case .thisDevice: "iphone"
        case .internet: "globe"
        }
    }
}

/// The camera, reading QR codes until one is found.
struct QRScanner: UIViewControllerRepresentable {
    let found: (String) -> Void

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .balanced,
            isHighlightingEnabled: true
        )
        scanner.delegate = context.coordinator
        try? scanner.startScanning()
        return scanner
    }

    func updateUIViewController(_ controller: DataScannerViewController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(found: found) }

    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let found: (String) -> Void
        private var done = false

        init(found: @escaping (String) -> Void) {
            self.found = found
        }

        func dataScanner(_ scanner: DataScannerViewController, didAdd items: [RecognizedItem], allItems: [RecognizedItem]) {
            guard !done else { return }
            for case .barcode(let code) in items {
                if let text = code.payloadStringValue {
                    done = true
                    scanner.stopScanning()
                    found(text)
                    return
                }
            }
        }
    }
}
