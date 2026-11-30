import ARKit
import AVFoundation
import SwiftUI
import UniformTypeIdentifiers
import Vision
import VisionKit

struct SendModelView: View {
    @Environment(\.dismiss) private var dismiss
    @State private var saved: [URL] = []
    @State private var file: URL?
    @State private var importing = false
    @State private var message = ""
    init(initialFile: URL? = nil) {
        _file = State(initialValue: initialFile)
    }

    var body: some View {
        NavigationView {
            Group {
                if let file {
                    TransferView(file: file)
                        .id(file)
                        .toolbar {
                            ToolbarItem(placement: .cancellationAction) {
                                Button("Выбрать другой") { self.file = nil }
                            }
                        }
                } else {
                    List {
                        if !saved.isEmpty {
                            Section("Сохранённые сканы") {
                                ForEach(saved, id: \.self) { url in
                                    Button(url.lastPathComponent) { file = url }
                                }
                            }
                        }
                        Button("Выбрать в «Файлах»…") { importing = true }
                        if !message.isEmpty { Text(message).foregroundStyle(.secondary) }
                    }
                    .navigationTitle("Отправить в редактор")
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Закрыть") { dismiss() }
                        }
                    }
                }
            }
        }
        .navigationViewStyle(.stack)
        .onAppear {
            saved = ModelFile.list()
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: ModelFile.formats.compactMap { UTType(filenameExtension: $0) }) { result in
            switch result {
            case .success(let url):
                file = url
                message = ""
            case .failure(let error):
                message = error.localizedDescription
            }
        }
    }
}

private struct TransferView: View {
    let file: URL
    @StateObject private var transfer = ModelTransfer()
    @State private var link = ""
    @State private var showLink = false
    @State private var scanTask: Task<Void, Never>?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(file.lastPathComponent).font(.headline)
            if transfer.cameraActive {
                qrCamera
                    .clipShape(RoundedRectangle(cornerRadius: 14))
                    .accessibilityLabel("Камера для QR-кода")
            } else if transfer.sending {
                ProgressView()
            } else if transfer.finished {
                Image(systemName: "checkmark.circle.fill")
                    .font(.largeTitle).foregroundStyle(.green)
            }
            Text(transfer.status)
            if !transfer.cameraActive && !transfer.sending && !transfer.finished {
                Button("Сканировать QR-код") {
                    Task { await transfer.readCode(file: file) }
                }.buttonStyle(.borderedProminent)
            }
            if !transfer.sending && !transfer.finished {
                DisclosureGroup("Вставить ссылку из редактора", isExpanded: $showLink) {
                    TextField("Ссылка Thod3D", text: $link)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .textFieldStyle(.roundedBorder)
                        .submitLabel(.go)
                        .onSubmit { sendCode(link) }
                    Button("Отправить по ссылке") { sendCode(link) }
                        .disabled(link.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                .font(.subheadline)
            }
            Spacer(minLength: 0)
        }
        .padding()
        .navigationTitle("Передача модели")
        .navigationBarTitleDisplayMode(.inline)
        .task { await transfer.readCode(file: file) }
        .onDisappear {
            transfer.stopCamera()
            scanTask?.cancel()
        }
    }

    @ViewBuilder
    private var qrCamera: some View {
        if #available(iOS 16, *), transfer.usesNativeScanner {
            NativeQRScanner(found: sendCode) {
                transfer.stopCamera()
                transfer.status = "Камера недоступна. Можно вставить ссылку из редактора."
            }
        } else {
            CameraPreview(session: transfer.camera)
        }
    }

    private func sendCode(_ value: String) {
        guard !transfer.sending, !transfer.finished else { return }
        guard let destination = TransferLink(value) else {
            if showLink { transfer.status = "Вставьте ссылку, скопированную из Thod3D." }
            return
        }
        transfer.stopCamera()
        showLink = false
        scanTask?.cancel()
        scanTask = Task { await transfer.send(file, to: destination) }
    }
}

@available(iOS 16, *)
private struct NativeQRScanner: UIViewControllerRepresentable {
    var found: (String) -> Void
    var unavailable: () -> Void

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let reader = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])],
                                               qualityLevel: .accurate, recognizesMultipleItems: true,
                                               isHighFrameRateTrackingEnabled: false, isPinchToZoomEnabled: true,
                                               isGuidanceEnabled: true, isHighlightingEnabled: true)
        reader.delegate = context.coordinator
        Task { @MainActor in
            do { try reader.startScanning() } catch { unavailable() }
        }
        return reader
    }

    func updateUIViewController(_ reader: DataScannerViewController, context: Context) {
        context.coordinator.parent = self
    }

    static func dismantleUIViewController(_ reader: DataScannerViewController, coordinator: Coordinator) {
        reader.stopScanning()
    }

    @MainActor
    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        var parent: NativeQRScanner
        init(_ parent: NativeQRScanner) { self.parent = parent }

        func dataScanner(_ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem],
                         allItems: [RecognizedItem]) {
            for case let .barcode(item) in addedItems {
                if let value = item.payloadStringValue, TransferLink(value) != nil {
                    parent.found(value)
                    return
                }
            }
        }

        func dataScanner(_ dataScanner: DataScannerViewController, becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
            parent.unavailable()
        }
    }
}

@MainActor
private final class ModelTransfer: ObservableObject {
    let camera = ARSession()
    @Published var cameraActive = false
    @Published var sending = false
    @Published var finished = false
    @Published var status = "В Thod3D откройте «Принять модель с iPhone»."

    var usesNativeScanner: Bool {
        if #available(iOS 16, *) { return DataScannerViewController.isSupported && DataScannerViewController.isAvailable }
        return false
    }

    func stopCamera() {
        camera.pause()
        cameraActive = false
    }

    func readCode(file: URL) async {
        guard !cameraActive, !sending, !finished else { return }
        guard await AVCaptureDevice.requestAccess(for: .video) else {
            status = "Разрешите доступ к камере в настройках iPhone."
            return
        }
        guard !Task.isCancelled else { return }
        cameraActive = true
        status = "Наведите камеру на крупный QR-код в Thod3D."
        if usesNativeScanner { return }

        let config = ARWorldTrackingConfiguration()
        config.isAutoFocusEnabled = true
        camera.run(config, options: [.resetTracking, .removeExistingAnchors])
        defer { stopCamera() }

        while !Task.isCancelled && cameraActive {
            if let link = detectLink() {
                camera.pause()
                cameraActive = false
                await send(file, to: link)
                return
            }
            try? await Task.sleep(nanoseconds: 400_000_000)
        }
    }

    private func detectLink() -> TransferLink? {
        guard let frame = camera.currentFrame else { return nil }
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr]
        guard (try? VNImageRequestHandler(cvPixelBuffer: frame.capturedImage).perform([request])) != nil else {
            return nil
        }
        return request.results?.lazy.compactMap { $0.payloadStringValue.flatMap(TransferLink.init) }.first
    }

    func send(_ file: URL, to link: TransferLink) async {
        guard !sending, !finished, !Task.isCancelled else { return }
        sending = true
        status = "Передаём модель в Thod3D…"
        defer { sending = false }

        let access = file.startAccessingSecurityScopedResource()
        defer { if access { file.stopAccessingSecurityScopedResource() } }
        do {
            let size = try file.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0
            guard (1...ModelFile.transferLimit).contains(size) else {
                status = "Выберите непустой файл размером до 256 МиБ."
                return
            }

            let config = URLSessionConfiguration.ephemeral
            config.timeoutIntervalForRequest = 180
            config.timeoutIntervalForResource = 360
            let session = URLSession(configuration: config, delegate: PinnedServer(link), delegateQueue: nil)
            defer { session.finishTasksAndInvalidate() }
            var request = URLRequest(url: link.url)
            request.httpMethod = "POST"
            request.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
            request.setValue(Data(file.lastPathComponent.utf8).base64EncodedString(), forHTTPHeaderField: "X-Model-Name")
            let (response, metadata) = try await session.upload(for: request, fromFile: file)
            guard let http = metadata as? HTTPURLResponse else { throw URLError(.badServerResponse) }
            finished = http.statusCode == 200
            status = String(data: response, encoding: .utf8).flatMap { $0.isEmpty ? nil : $0 }
                ?? "Ошибка передачи (\(http.statusCode))."
        } catch is CancellationError {
            status = "Передача отменена."
        } catch {
            status = "Не удалось передать модель. Проверьте локальную сеть и откройте новый QR-код в Thod3D."
        }
    }
}
