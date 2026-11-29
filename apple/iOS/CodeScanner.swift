import AVFoundation
import SwiftUI
import UIKit
import Vision
import VisionKit

/// Scan Code: the camera looking for an XMPP invitation or contact code, and Paste for a link
/// copied instead. Calls `found` once, with the first code Xenia understands; the caller decides
/// what it leads to and asks before anything happens.
struct CodeSheet: View {
    let found: (String) -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var access = CameraAccess.current
    @State private var hasFound = false
    /// Bumped by each code that isn't Xenia's, to say so for a moment.
    @State private var strangers = 0
    @State private var showsStranger = false

    var body: some View {
        NavigationStack {
            ZStack {
                Color.black.ignoresSafeArea()
                camera
            }
            .overlay(alignment: .bottom) {
                VStack(spacing: Theme.Spacing.l) {
                    if showsStranger {
                        Text(OnboardingCopy.notACode)
                            .font(.subheadline.weight(.semibold))
                            .padding(.horizontal, Theme.Spacing.l)
                            .padding(.vertical, Theme.Spacing.s)
                            .glassEffect(.regular, in: .capsule)
                            .transition(reduceMotion ? .opacity : .scale(scale: 0.9).combined(with: .opacity))
                    }
                    PasteButton(payloadType: String.self) { texts in
                        _ = texts.first { take($0) }
                    }
                    .labelStyle(.titleAndIcon)
                }
                .padding(.bottom, Theme.Spacing.xxl)
                .animation(Theme.Motion.panel, value: showsStranger)
            }
            .navigationTitle(AccountsCopy.scanCode)
            .navigationBarTitleDisplayMode(.inline)
            .toolbarBackground(.hidden, for: .navigationBar)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel) { dismiss() }
                }
            }
        }
        .environment(\.colorScheme, .dark)
        .task {
            guard access == .notDetermined else { return }
            access = await AVCaptureDevice.requestAccess(for: .video) ? .authorized : .denied
        }
        .onChange(of: scenePhase) { _, phase in
            // Allowed in Settings meanwhile: the camera comes on without leaving and coming back.
            if phase == .active, access == .denied { access = CameraAccess.current }
        }
        .task(id: strangers) {
            guard strangers > 0 else { return }
            showsStranger = true
            try? await Task.sleep(for: .seconds(2))
            showsStranger = false
        }
        .sensoryFeedback(.success, trigger: hasFound)
    }

    @ViewBuilder
    private var camera: some View {
        switch access {
        case .authorized:
            if DataScannerViewController.isSupported, DataScannerViewController.isAvailable {
                DataScanner(onCode: take)
                    .ignoresSafeArea()
            } else if AVCaptureDevice.default(for: .video) == nil {
                ContentUnavailableView(OnboardingCopy.noCamera, systemImage: "camera.fill")
            } else {
                MetadataScanner(onCode: take)
                    .ignoresSafeArea()
                    .overlay {
                        RoundedRectangle(cornerRadius: 28, style: .continuous)
                            .strokeBorder(.white.opacity(0.85), lineWidth: 3)
                            .frame(width: 240, height: 240)
                            .accessibilityHidden(true)
                    }
            }
        case .notDetermined:
            Color.clear
        case .denied:
            ContentUnavailableView {
                Label(OnboardingCopy.noCameraAccess, systemImage: "camera.fill")
            } actions: {
                Button(OnboardingCopy.openSettings) {
                    if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                }
                .buttonStyle(.bordered)
            }
        }
    }

    /// Whether `text` was a code Xenia understands; the first one ends the scan.
    private func take(_ text: String) -> Bool {
        guard !hasFound else { return true }
        guard let parsed = OnboardingRoute.parse(text) else {
            // The camera reports a code it keeps seeing on every frame: say so once at a time.
            if !showsStranger { strangers += 1 }
            return false
        }
        hasFound = true
        found(parsed.raw)
        return true
    }
}

private enum CameraAccess {
    case notDetermined, authorized, denied

    static var current: CameraAccess {
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized: .authorized
        case .notDetermined: .notDetermined
        case .denied, .restricted: .denied
        @unknown default: .denied
        }
    }
}

// MARK: - VisionKit

/// The system's scanner, which outlines the code it sees, as the Camera app does.
private struct DataScanner: UIViewControllerRepresentable {
    let onCode: (String) -> Bool

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .balanced,
            recognizesMultipleItems: false,
            isHighFrameRateTrackingEnabled: false,
            isPinchToZoomEnabled: true,
            isGuidanceEnabled: false,
            isHighlightingEnabled: true
        )
        scanner.delegate = context.coordinator
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {
        context.coordinator.onCode = onCode
        if !scanner.isScanning, !context.coordinator.isDone {
            try? scanner.startScanning()
        }
    }

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        scanner.stopScanning()
    }

    func makeCoordinator() -> Coordinator { Coordinator(onCode: onCode) }

    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        var onCode: (String) -> Bool
        private(set) var isDone = false

        init(onCode: @escaping (String) -> Bool) {
            self.onCode = onCode
        }

        func dataScanner(_ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
            read(addedItems, in: dataScanner)
        }

        func dataScanner(_ dataScanner: DataScannerViewController, didTapOn item: RecognizedItem) {
            read([item], in: dataScanner)
        }

        private func read(_ items: [RecognizedItem], in scanner: DataScannerViewController) {
            guard !isDone else { return }
            for item in items {
                guard case .barcode(let code) = item, let text = code.payloadStringValue else { continue }
                if onCode(text) {
                    isDone = true
                    scanner.stopScanning()
                    return
                }
            }
        }
    }
}

// MARK: - AVFoundation

/// For phones VisionKit's scanner can't run on: the camera's own code reading.
private struct MetadataScanner: UIViewRepresentable {
    let onCode: @MainActor (String) -> Bool

    func makeUIView(context: Context) -> PreviewView {
        let view = PreviewView()
        let reader = context.coordinator
        reader.onCode = onCode
        if reader.configure() {
            view.previewLayer.session = reader.session
            view.previewLayer.videoGravity = .resizeAspectFill
            reader.start()
        }
        return view
    }

    func updateUIView(_ view: PreviewView, context: Context) {
        context.coordinator.onCode = onCode
    }

    static func dismantleUIView(_ view: PreviewView, coordinator: MetadataReader) {
        coordinator.stop()
    }

    func makeCoordinator() -> MetadataReader { MetadataReader() }
}

private final class PreviewView: UIView {
    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }

    var previewLayer: AVCaptureVideoPreviewLayer {
        // The layer class above makes this always true.
        layer as! AVCaptureVideoPreviewLayer
    }
}

/// The capture session and its code reading. The session starts and stops on its own queue, as
/// AVFoundation asks; codes arrive on the main queue.
nonisolated private final class MetadataReader: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
    let session = AVCaptureSession()
    var onCode: @MainActor (String) -> Bool = { _ in false }
    private let queue = DispatchQueue(label: "dev.xenia.code-scanner")
    private var isDone = false

    /// False without a camera to read from (the simulator, say).
    func configure() -> Bool {
        guard let camera = AVCaptureDevice.default(for: .video),
              let input = try? AVCaptureDeviceInput(device: camera),
              session.canAddInput(input) else { return false }
        session.addInput(input)
        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else { return false }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        guard output.availableMetadataObjectTypes.contains(.qr) else { return false }
        output.metadataObjectTypes = [.qr]
        return true
    }

    func start() {
        queue.async { self.session.startRunning() }
    }

    func stop() {
        queue.async { self.session.stopRunning() }
    }

    func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput metadataObjects: [AVMetadataObject], from connection: AVCaptureConnection) {
        let texts = metadataObjects.compactMap { ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }
        MainActor.assumeIsolated {
            guard !isDone else { return }
            for text in texts where onCode(text) {
                isDone = true
                stop()
                return
            }
        }
    }
}
