import ARKit
import AVFoundation
import SwiftUI

@MainActor
final class Scanner: ObservableObject {
    let capture = ScanCapture()
    @Published var status = "Наведите камеру на QR-код iPhone в Thod3D"
    @Published var connected = false
    @Published var active = false
    @Published var paused = false
    @Published var triangles = 0
    private var run: Task<Void, Never>?
    private var control: String?
    private var remoteFinished = false
    private var lastScannedLink: ScanLink?

    func startCamera() async {
        guard capture.supportsDepth || capture.supportsMesh else {
            status = "На этом iPhone нет поддержки глубины или сетки ARKit"
            return
        }
        guard await AVCaptureDevice.requestAccess(for: .video) else {
            status = "Разрешите доступ к камере в настройках iPhone"
            return
        }
        capture.start()
        while !Task.isCancelled {
            if !active, let link = capture.scanCode(), link != lastScannedLink {
                lastScannedLink = link
                connect(link)
            }
            try? await Task.sleep(nanoseconds: 450_000_000)
        }
    }

    func connect(_ value: String) {
        guard let link = ScanLink(value) else {
            status = "Вставьте ссылку iPhone из Thod3D"
            return
        }
        connect(link)
    }

    private func connect(_ link: ScanLink) {
        guard !active else { return }
        active = true
        paused = false
        triangles = 0
        control = nil
        remoteFinished = false
        capture.resetStream()
        run = Task { await stream(link) }
    }

    func togglePause() {
        paused.toggle()
        control = paused ? "pause" : "continue"
    }

    func finish() {
        guard connected else {
            run?.cancel()
            status = "Соединение закрыто"
            return
        }
        control = "finish"
    }

    private func stream(_ link: ScanLink) async {
        let identity = (UUID().uuidString.replacingOccurrences(of: "-", with: "")
            + UUID().uuidString.prefix(8)).lowercased()
        var hasHello = false
        var lastAck: UInt64 = 0
        var pending: [(UInt8, Data)] = []
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 10
        let session = URLSession(configuration: config, delegate: PinnedServer(link), delegateQueue: nil)
        defer {
            session.invalidateAndCancel()
            active = false
            connected = false
        }
        while !Task.isCancelled {
            status = hasHello ? "Переподключение к Thod3D…" : "Подключение к Thod3D…"
            let socket = session.webSocketTask(with: link.url)
            socket.maximumMessageSize = 8 * 1024 * 1024
            socket.resume()
            defer { socket.cancel(with: .normalClosure, reason: nil) }
            do {
                let hello: [String: Any] = hasHello
                    ? ["device_id": identity, "last_seq": lastAck]
                    : ["device_id": identity, "device": UIDevice.current.model, "platform": "ios",
                       "depth": capture.supportsDepth, "mesh": capture.supportsMesh, "camera": true]
                let intro = try await exchange(socket, hasHello ? 9 : 1, 0, JSONSerialization.data(withJSONObject: hello))
                if let message = intro.message {
                    if !hasHello && message.contains("resume") {
                        hasHello = true
                        continue
                    }
                    status = message
                    return
                }
                hasHello = true
                let confirmed = min(UInt64(pending.count), intro.last_seq - min(lastAck, intro.last_seq))
                if confirmed > 0, pending.prefix(Int(confirmed)).contains(where: { $0.0 == 6 && $0.1 == Data("\"finish\"".utf8) }) {
                    status = "Захват завершён"
                    return
                }
                pending.removeFirst(Int(confirmed))
                lastAck = intro.last_seq
                connected = true
                status = "Сканирование"
                while !Task.isCancelled {
                    if remoteFinished { return }
                    if pending.isEmpty {
                        if let command = control {
                            pending = [(6, try JSONEncoder().encode(command))]
                            control = nil
                        } else {
                            pending = paused ? [] : capture.packets(poseSequence: lastAck + 1)
                            if pending.isEmpty { pending = [(8, Data())] }
                        }
                    }
                    let (kind, data) = pending[0]
                    let seq = lastAck + 1
                    let ack = try await exchange(socket, kind, seq, data)
                    if let message = ack.message {
                        status = message
                        return
                    }
                    guard ack.last_seq == seq, ack.next_seq == seq + 1 else { throw URLError(.badServerResponse) }
                    lastAck = seq
                    pending.removeFirst()
                    if kind == 6, (try? JSONDecoder().decode(String.self, from: data)) == "finish" {
                        status = "Захват завершён"
                        return
                    }
                    if pending.isEmpty { try await Task.sleep(nanoseconds: 170_000_000) }
                }
            } catch {
                connected = false
                if Task.isCancelled { return }
                if let error = error as? URLError,
                   [.serverCertificateUntrusted, .serverCertificateHasUnknownRoot, .secureConnectionFailed].contains(error.code) {
                    status = "Сертификат ПК не совпал. Откройте актуальный QR-код Thod3D"
                    return
                }
                status = "Связь прервана. Повторное подключение…"
                socket.cancel(with: .goingAway, reason: nil)
                try? await Task.sleep(nanoseconds: 1_500_000_000)
            }
        }
    }

    private func exchange(_ socket: URLSessionWebSocketTask, _ kind: UInt8, _ seq: UInt64, _ payload: Data) async throws -> ScanWire.Ack {
        let watchdog = Task {
            try await Task.sleep(nanoseconds: 12_000_000_000)
            socket.cancel(with: .goingAway, reason: nil)
        }
        defer { watchdog.cancel() }
        try await socket.send(.data(ScanWire.packet(kind, seq, payload)))
        while true {
            guard case let .data(bytes) = try await socket.receive(),
                  let (kind, payload) = ScanWire.unpack(bytes) else { throw URLError(.cannotDecodeRawData) }
            if kind == 7 { return try JSONDecoder().decode(ScanWire.Ack.self, from: payload) }
            if kind == 10 {
                struct Stats: Decodable { let triangles: Int }
                struct State: Decodable { let mesh: Stats; let phase: String }
                if let state = try? JSONDecoder().decode(State.self, from: payload) {
                    triangles = state.mesh.triangles
                    remoteFinished = ["finished", "cancelled"].contains(state.phase)
                    if remoteFinished { status = state.phase == "finished" ? "Захват завершён" : "Захват отменён" }
                }
            }
        }
    }
}

struct CameraPreview: UIViewRepresentable {
    let session: ARSession
    func makeUIView(context: Context) -> ARSCNView {
        let view = ARSCNView()
        view.session = session
        return view
    }
    func updateUIView(_ uiView: ARSCNView, context: Context) {}
}

struct ContentView: View {
    @StateObject private var scanner = Scanner()
    @State private var link = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("ThodScanner").font(.title.bold())
            CameraPreview(session: scanner.capture.session)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .clipShape(RoundedRectangle(cornerRadius: 16))
            Text(scanner.status).font(.headline)
            if scanner.active {
                Text("Треугольников на ПК: \(scanner.triangles)").foregroundStyle(.secondary)
                HStack {
                    Button(scanner.paused ? "Продолжить" : "Пауза") { scanner.togglePause() }
                        .disabled(!scanner.connected)
                    Button(scanner.connected ? "Завершить" : "Отключиться") { scanner.finish() }
                }.buttonStyle(.bordered)
            } else {
                TextField("Ссылка подключения Thod3D", text: $link)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .textFieldStyle(.roundedBorder)
                Button("Подключиться") { scanner.connect(link) }
                    .buttonStyle(.borderedProminent)
                    .disabled(link.isEmpty)
            }
        }
        .padding()
        .task { await scanner.startCamera() }
        .onOpenURL { scanner.connect($0.absoluteString) }
    }
}
