import SceneKit
import SwiftUI

struct ContentView: View {
    @Environment(\.scenePhase) private var phase
    @StateObject private var scanner = ScanCapture()
    @State private var width = 0.7
    @State private var sendModel = false
    @State private var confirmNew = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("ThodScanner").font(.title.bold())
            preview
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .clipShape(RoundedRectangle(cornerRadius: 16))
            Text(scanner.status).font(.headline)
            if !scanner.mesh.triangles.isEmpty {
                Text("Треугольников: \(scanner.mesh.triangles.count)").foregroundStyle(.secondary)
            }
            if !scanner.scanning && (scanner.mesh.triangles.isEmpty || scanner.saved) {
                VStack(alignment: .leading) {
                    Text("Область захвата: \(Int(width * 100)) см")
                    Slider(value: $width, in: 0.3...2.0, step: 0.1)
                        .accessibilityLabel("Сторона области захвата")
                }
            }
            controls
        }
        .padding()
        .onChange(of: phase) { value in
            if value == .background { scanner.stop() }
        }
        .sheet(isPresented: $sendModel) { SendModelView() }
        .alert("Начать новый скан?", isPresented: $confirmNew) {
            Button("Начать заново", role: .destructive) { start(fresh: true) }
            Button("Отмена", role: .cancel) {}
        } message: {
            Text("Текущий скан ещё не сохранён.")
        }
    }

    @ViewBuilder
    private var preview: some View {
        if scanner.scanning {
            CameraPreview(session: scanner.session, overlay: scanner.overlay)
                .overlay {
                    Image(systemName: "plus")
                        .font(.title2.bold())
                        .foregroundStyle(.white)
                        .shadow(radius: 3)
                        .accessibilityHidden(true)
                }
        } else if !scanner.mesh.triangles.isEmpty {
            SceneView(scene: scanner.scene, options: [.allowsCameraControl, .autoenablesDefaultLighting])
        } else {
            Rectangle()
                .fill(.quaternary)
                .overlay {
                    Image(systemName: "viewfinder")
                        .font(.system(size: 64))
                        .foregroundStyle(.secondary)
                }
        }
    }

    @ViewBuilder
    private var controls: some View {
        if scanner.scanning {
            Button("Стоп") { scanner.stop() }
                .buttonStyle(.borderedProminent)
                .tint(.red)
        } else {
            HStack {
                if scanner.mesh.triangles.isEmpty || scanner.saved {
                    Button(scanner.saved ? "Новый скан" : "Начать сканирование") {
                        start(fresh: true)
                    }.buttonStyle(.borderedProminent)
                } else {
                    Button("Сохранить модель") { Task { await scanner.save() } }
                        .buttonStyle(.borderedProminent)
                    Button("Продолжить") { start(fresh: false) }
                        .buttonStyle(.bordered)
                }
            }.disabled(scanner.saving)
            HStack {
                Button("Отправить в редактор") { sendModel = true }
                    .buttonStyle(.bordered)
                if !scanner.mesh.triangles.isEmpty && !scanner.saved {
                    Button("Новый скан") { confirmNew = true }
                        .buttonStyle(.bordered)
                }
            }.disabled(scanner.saving)
        }
    }

    private func start(fresh: Bool) {
        Task { await scanner.start(width: Float(width), fresh: fresh) }
    }
}
