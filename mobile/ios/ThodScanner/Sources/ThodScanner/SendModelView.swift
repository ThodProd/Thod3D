import ARKit
import AVFoundation
import SwiftUI
import UniformTypeIdentifiers
import Vision

struct SendModelView: View {
    @Environment(\.dismiss) private var dismiss
    @State private var saved: [URL] = []
    @State private var file: URL?
    @State private var importing = false
    @State private var message = ""
    private let formats = ["stl", "obj", "ply"]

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
            saved = ((try? FileManager.default.contentsOfDirectory(
                at: documentsFolder(), includingPropertiesForKeys: nil, options: [.skipsHiddenFiles]
            )) ?? []).filter { formats.contains($0.pathExtension.lowercased()) }
                .sorted { $0.lastPathComponent > $1.lastPathComponent }
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: formats.compactMap { UTType(filenameExtension: $0) }) { result in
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

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(file.lastPathComponent).font(.headline)
            if transfer.cameraActive {
                CameraPreview(session: transfer.camera)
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
            Spacer(minLength: 0)
        }
        .padding()
        .navigationTitle("Передача модели")
        .navigationBarTitleDisplayMode(.inline)
        .task { await transfer.readCode(file: file) }
        .onDisappear { transfer.camera.pause() }
    }
}

@MainActor
private final class ModelTransfer: ObservableObject {
    let camera = ARSession()
    @Published var cameraActive = false
    @Published var sending = false
    @Published var finished = false
    @Published var status = "В Thod3D откройте «Принять модель с iPhone»."

    func readCode(file: URL) async {
        guard !cameraActive, !sending, !finished else { return }
        guard await AVCaptureDevice.requestAccess(for: .video) else {
            status = "Разрешите доступ к камере в настройках iPhone."
            return
        }
        guard !Task.isCancelled else { return }
        camera.run(ARWorldTrackingConfiguration(), options: [.resetTracking, .removeExistingAnchors])
        cameraActive = true
        status = "Наведите камеру на QR-код в Thod3D."
        defer {
            camera.pause()
            cameraActive = false
        }

        while !Task.isCancelled {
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

    private func send(_ file: URL, to link: TransferLink) async {
        sending = true
        status = "Передаём модель в Thod3D…"
        defer { sending = false }

        let access = file.startAccessingSecurityScopedResource()
        defer { if access { file.stopAccessingSecurityScopedResource() } }
        do {
            let size = try file.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0
            guard (1...32 * 1024 * 1024).contains(size) else {
                status = "Выберите непустой файл размером до 32 МиБ."
                return
            }

            let config = URLSessionConfiguration.ephemeral
            config.timeoutIntervalForRequest = 60
            config.timeoutIntervalForResource = 90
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

func documentsFolder() -> URL {
    FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
}
