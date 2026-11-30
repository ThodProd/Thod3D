import SceneKit
import SwiftUI

enum ScannerStyle {
    static let canvas = Color(red: 0.032, green: 0.049, blue: 0.075)
    static let panel = Color(red: 0.065, green: 0.092, blue: 0.135)
    static let accent = Color(red: 0.49, green: 0.92, blue: 0.75)
    static let muted = Color(red: 0.63, green: 0.70, blue: 0.79)
    static let edge = Color.white.opacity(0.10)
}

struct ScanAction: ButtonStyle {
    var prominent = false
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.subheadline.weight(.semibold))
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity, minHeight: 48)
            .foregroundStyle(prominent ? ScannerStyle.canvas : Color.white)
            .background(prominent ? ScannerStyle.accent : ScannerStyle.panel, in: RoundedRectangle(cornerRadius: 14))
            .overlay { RoundedRectangle(cornerRadius: 14).strokeBorder(ScannerStyle.edge) }
            .opacity(enabled ? (configuration.isPressed ? 0.75 : 1) : 0.42)
    }
}

struct ScenePreview: UIViewRepresentable {
    var scene: SCNScene
    var interactive = true

    func makeUIView(context: Context) -> SCNView {
        let view = SCNView()
        view.autoenablesDefaultLighting = true
        view.antialiasingMode = .multisampling2X
        view.allowsCameraControl = interactive
        view.preferredFramesPerSecond = 30
        view.backgroundColor = .clear
        view.rendersContinuously = false
        return view
    }

    func updateUIView(_ view: SCNView, context: Context) {
        if view.scene !== scene {
            view.scene = scene
            view.pointOfView = scene.rootNode.childNodes.first(where: { $0.camera != nil })
        }
        view.setNeedsDisplay()
    }
}

struct ContentView: View {
    @Environment(\.scenePhase) private var phase
    @StateObject private var scanner = ScanCapture()
    @AppStorage("scan.width") private var width = 0.35
    @AppStorage("scan.faces") private var targetFaces = 350_000
    @AppStorage("scan.edgeMM") private var edgeMM = 4.0
    @AppStorage("scan.texture") private var texturePixels = 4096
    @AppStorage("scan.removeBackground") private var removeBackground = true
    @AppStorage("scan.fillToTarget") private var fillToTarget = false
    @AppStorage("scan.optimizePlanes") private var optimizePlanes = false
    @State private var showQuality = false
    @State private var faceDraft = ""
    @State private var showWireframe = true
    @State private var largeModel = false
    @State private var library = false
    @State private var send = false
    @State private var naming = false
    @State private var confirmNew = false
    @State private var modelName = ""

    private var result: Bool { !scanner.mesh.triangles.isEmpty && !scanner.scanning }

    var body: some View {
        VStack(spacing: 0) {
            if library {
                ModelLibrary()
            } else {
                VStack(spacing: 12) {
                    header
                    viewfinder
                    scanPanel
                }
                .padding(.horizontal, 18)
                .padding(.top, 8)
                .padding(.bottom, 12)
            }
            tabBar
        }
        .background(ScannerStyle.canvas.ignoresSafeArea())
        .preferredColorScheme(.dark)
        .tint(ScannerStyle.accent)
        .onChange(of: phase) { if $0 == .background { scanner.pause() } }
        .sheet(isPresented: $send) { SendModelView() }
        .sheet(isPresented: $naming) { nameSheet }
        .sheet(isPresented: $showQuality) { qualitySheet }
        .alert("Начать новый скан?", isPresented: $confirmNew) {
            Button("Начать заново", role: .destructive) { start(fresh: true) }
            Button("Отмена", role: .cancel) {}
        } message: {
            Text("Текущая модель ещё не сохранена.")
        }
    }

    private var header: some View {
        HStack(spacing: 11) {
            Image(systemName: "viewfinder")
                .font(.system(size: 23, weight: .semibold))
                .foregroundStyle(ScannerStyle.accent)
                .frame(width: 42, height: 42)
                .background(ScannerStyle.panel, in: RoundedRectangle(cornerRadius: 13))
            VStack(alignment: .leading, spacing: 2) {
                Text("ThodScanner").font(.title3.weight(.bold))
                Text(scanner.paused ? "На паузе" : result ? "Предпросмотр модели" : "3D-сканирование").font(.caption).foregroundStyle(ScannerStyle.muted)
            }
            Spacer()
            if result && !scanner.paused {
                Button(action: openQuality) {
                    Image(systemName: "slider.horizontal.3")
                        .font(.title3)
                        .padding(9)
                }
                .accessibilityLabel("Качество скана")
                .disabled(scanner.saving)
            }
            if scanner.scanning {
                Label("Захват", systemImage: "circle.fill")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(ScannerStyle.accent)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 7)
                    .background(ScannerStyle.panel, in: Capsule())
                    .accessibilityLabel("Идёт захват")
            }
        }
    }

    private var viewfinder: some View {
        ZStack {
            if scanner.scanning {
                captureViews
            } else if result {
                ScenePreview(scene: scanner.scene)
            } else {
                RadialGradient(colors: [ScannerStyle.panel, ScannerStyle.canvas],
                               center: .center, startRadius: 30, endRadius: 280)
                VStack(spacing: 12) {
                    Image(systemName: "cube.transparent")
                        .font(.system(size: 72, weight: .ultraLight))
                        .foregroundStyle(ScannerStyle.accent)
                    Text("Новый скан").font(.title3.weight(.semibold))
                }
                .accessibilityAddTraits(.isHeader)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .clipped()
        .overlay(alignment: .bottomTrailing) {
            if !scanner.scanning && result {
                Text("\(scanner.mesh.triangles.count.formatted()) граней")
                    .font(.caption.monospacedDigit())
                    .padding(.horizontal, 10).padding(.vertical, 6)
                    .background(ScannerStyle.canvas.opacity(0.8), in: Capsule())
                    .padding(10)
                    .allowsHitTesting(false)
            }
        }
        .overlay(alignment: .topLeading) {
            if scanner.scanning { lidarStatus.padding(10) }
        }
        .overlay(alignment: .topTrailing) {
            if scanner.scanning {
                HStack(spacing: 8) {
                    if scanner.supportsTorch {
                        Button {
                            scanner.toggleTorch()
                        } label: {
                            cameraControl(scanner.torchOn ? "flashlight.on.fill" : "flashlight.off.fill",
                                          active: scanner.torchOn)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(scanner.torchOn ? "Выключить фонарик" : "Включить фонарик")
                    }
                    Button {
                        showWireframe.toggle()
                    } label: {
                        cameraControl("square.grid.3x3", active: showWireframe)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(showWireframe ? "Скрыть каркас" : "Показать каркас")
                }
                .padding(10)
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 20))
        .overlay { RoundedRectangle(cornerRadius: 20).strokeBorder(ScannerStyle.edge) }
    }

    private var lidarStatus: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 5) {
                Image(systemName: "waveform.path")
                Text("LiDAR")
            }
            .font(.caption2.weight(.bold))
            .foregroundStyle(ScannerStyle.accent)
            Text(scanner.status)
                .font(.caption2)
                .lineLimit(2)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .padding(9)
        .frame(width: 164, height: 62, alignment: .topLeading)
        .background(ScannerStyle.canvas.opacity(0.88), in: RoundedRectangle(cornerRadius: 12))
        .allowsHitTesting(false)
    }

    private func cameraControl(_ symbol: String, active: Bool) -> some View {
        Image(systemName: symbol)
            .font(.title3)
            .foregroundStyle(active ? ScannerStyle.accent : .white)
            .frame(width: 44, height: 44)
            .background(ScannerStyle.canvas.opacity(0.84), in: RoundedRectangle(cornerRadius: 12))
    }

    private var captureViews: some View {
        GeometryReader { layout in
            let full = layout.size
            let small = CGSize(width: min(140, full.width * 0.44), height: min(122, full.height * 0.46))
            let fullCenter = CGPoint(x: full.width / 2, y: full.height / 2)
            let smallCenter = CGPoint(x: full.width - small.width / 2 - 10,
                                      y: full.height - small.height / 2 - 10)
            ZStack(alignment: .topLeading) {
                capturePane(cameraPane, isSmall: largeModel, full: full, small: small,
                            fullCenter: fullCenter, smallCenter: smallCenter,
                            label: "Камера", accessibility: "Развернуть камеру")
                capturePane(liveModelPane, isSmall: !largeModel, full: full, small: small,
                            fullCenter: fullCenter, smallCenter: smallCenter,
                            label: "3D-модель", accessibility: "Развернуть 3D-модель")
            }
            .frame(width: full.width, height: full.height)
        }
    }

    private func capturePane<V: View>(_ content: V, isSmall: Bool, full: CGSize, small: CGSize,
                                      fullCenter: CGPoint, smallCenter: CGPoint,
                                      label: String, accessibility: String) -> some View {
        content
            .frame(width: isSmall ? small.width : full.width, height: isSmall ? small.height : full.height)
            .clipShape(RoundedRectangle(cornerRadius: isSmall ? 13 : 0))
            .overlay {
                if isSmall {
                    Button {
                        largeModel.toggle()
                    } label: {
                        ZStack(alignment: .bottom) {
                            Color.clear
                            HStack(spacing: 6) {
                                Text(label).lineLimit(1)
                                Spacer(minLength: 2)
                                Image(systemName: "arrow.up.left.and.arrow.down.right")
                            }
                            .font(.caption2.weight(.semibold))
                            .padding(6)
                            .background(ScannerStyle.canvas.opacity(0.9))
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(accessibility)
                    .clipShape(RoundedRectangle(cornerRadius: 13))
                    .overlay { RoundedRectangle(cornerRadius: 13).strokeBorder(.white.opacity(0.28)).allowsHitTesting(false) }
                }
            }
            .position(isSmall ? smallCenter : fullCenter)
            .zIndex(isSmall ? 1 : 0)
    }

    private var cameraPane: some View {
        CameraPreview(session: scanner.session, wireframe: scanner.wireframe, showWireframe: showWireframe)
            .overlay {
                RoundedRectangle(cornerRadius: 14)
                    .strokeBorder(scanner.targetReady ? ScannerStyle.accent : .white,
                                  style: StrokeStyle(lineWidth: 1.6, dash: [14, 7]))
                    .frame(width: largeModel ? 30 : 62, height: largeModel ? 30 : 62)
                    .shadow(color: .black.opacity(0.92), radius: 2)
                    .overlay {
                        Image(systemName: scanner.targetReady ? "checkmark" : "plus")
                            .font(largeModel ? .caption2 : .subheadline.weight(.semibold))
                            .foregroundStyle(.white)
                            .shadow(color: .black, radius: 3)
                    }
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
    }

    private var liveModelPane: some View {
        ZStack {
            ScannerStyle.panel
            if scanner.mesh.triangles.isEmpty {
                Image(systemName: "cube.transparent")
                    .font(.title)
                    .foregroundStyle(ScannerStyle.muted)
            } else {
                ScenePreview(scene: scanner.liveScene, interactive: false)
            }
        }
        .overlay(alignment: .bottomLeading) {
            if largeModel {
                Text("\(scanner.mesh.triangles.count.formatted()) снято")
                    .font(.caption.monospacedDigit())
                    .padding(8)
                    .background(ScannerStyle.canvas.opacity(0.8), in: Capsule())
                    .padding(10)
            }
        }
        .allowsHitTesting(false)
    }

    private var scanPanel: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !scanner.scanning && (scanner.finishing || scanner.saving) {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(scanner.saving ? "Сохраняем модель…" : scanner.status)
                }
                .font(.caption).foregroundStyle(ScannerStyle.muted)
            } else if !scanner.scanning {
                Text(scanner.status).font(.caption).foregroundStyle(ScannerStyle.muted)
            }
            if scanner.scanning || scanner.paused {
                HStack(spacing: 8) {
                    Button("Отмена") { scanner.cancel() }
                        .buttonStyle(ScanAction())
                    Button {
                        if scanner.paused { start(fresh: false) } else { scanner.pause() }
                    } label: {
                        Label(scanner.paused ? "Продолжить" : "Пауза",
                              systemImage: scanner.paused ? "play.fill" : "pause.fill")
                    }
                    .buttonStyle(ScanAction(prominent: true))
                    Button("Стоп") { scanner.stop() }
                        .buttonStyle(ScanAction())
                        .disabled(scanner.mesh.triangles.isEmpty)
                }
            } else if result && scanner.savedFile == nil {
                HStack(spacing: 10) {
                    if scanner.finishing {
                        Button("Отмена") { scanner.cancel() }.buttonStyle(ScanAction())
                    } else {
                        Button("Продолжить") { start(fresh: false) }
                            .buttonStyle(ScanAction())
                            .disabled(scanner.saving)
                    }
                    Button("Сохранить модель") {
                        modelName = ""
                        naming = true
                    }
                    .buttonStyle(ScanAction(prominent: true))
                    .disabled(scanner.saving || scanner.finishing)
                }
            } else {
                if !result {
                    HStack {
                        Text("Область захвата").font(.subheadline.weight(.medium))
                        Spacer()
                        Text("\(Int((width * 100).rounded())) см")
                            .font(.subheadline.monospacedDigit()).foregroundStyle(ScannerStyle.accent)
                    }
                    Slider(value: $width, in: 0.08...2.0, step: 0.01).accessibilityLabel("Область захвата")
                    Button {
                        openQuality()
                    } label: {
                        Label("Качество скана", systemImage: "slider.horizontal.3")
                            .font(.subheadline.weight(.semibold))
                    }
                    .padding(.vertical, 3)
                }
                HStack(spacing: 10) {
                    Button(result ? "Новый скан" : "Начать сканирование") { start(fresh: true) }
                        .buttonStyle(ScanAction(prominent: true))
                    if result {
                        Button("Мои модели") { library = true }.buttonStyle(ScanAction())
                    }
                }
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(ScannerStyle.panel.opacity(0.70), in: RoundedRectangle(cornerRadius: 17))
        .overlay { RoundedRectangle(cornerRadius: 17).strokeBorder(ScannerStyle.edge) }
    }

    private var tabBar: some View {
        HStack(spacing: 0) {
            tab("Сканер", "viewfinder", selected: !library) { library = false }
            tab("Мои модели", "square.stack.3d.up", selected: library) {
                scanner.pause()
                library = true
            }
            tab("В редактор", "qrcode", selected: false) {
                scanner.pause()
                send = true
            }
            if result && !scanner.paused && scanner.savedFile == nil {
                tab("Заново", "plus.square", selected: false) { confirmNew = true }
            }
        }
        .padding(.horizontal, 10)
        .padding(.top, 7)
        .background(alignment: .top) {
            Rectangle().fill(ScannerStyle.panel)
                .overlay(alignment: .top) { Rectangle().fill(ScannerStyle.edge).frame(height: 1) }
                .ignoresSafeArea(edges: .bottom)
        }
        .disabled(scanner.saving)
    }

    private func tab(_ title: String, _ icon: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            VStack(spacing: 5) {
                Image(systemName: icon).font(.system(size: 20, weight: .medium))
                Text(title).font(.caption2.weight(.semibold)).lineLimit(1)
            }
            .frame(maxWidth: .infinity, minHeight: 45)
            .foregroundStyle(selected ? ScannerStyle.accent : ScannerStyle.muted)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var nameSheet: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                Text("Сохранить модель").font(.title2.bold())
                Spacer()
                Button { naming = false } label: {
                    Image(systemName: "xmark.circle.fill").font(.title3)
                }.accessibilityLabel("Закрыть")
            }
            TextField("Имя модели", text: $modelName)
                .padding(14)
                .background(ScannerStyle.panel, in: RoundedRectangle(cornerRadius: 12))
                .submitLabel(.done)
                .onSubmit(save)
            Button("Сохранить в «Мои модели»", action: save)
                .buttonStyle(ScanAction(prominent: true))
                .disabled(modelName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            Spacer()
        }
        .padding(22)
        .background(ScannerStyle.canvas.ignoresSafeArea())
    }

    private func save() {
        guard !modelName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        let name = modelName
        naming = false
        Task { await scanner.save(name: name) }
    }

    private var qualitySheet: some View {
        NavigationView {
            Form {
                Section("Профиль") {
                    Menu("Выбрать профиль") {
                        Button("Быстрый") { setQuality(faces: 90_000, spacing: 10, pixels: 1024) }
                        Button("Детальный") { setQuality(faces: 350_000, spacing: 4, pixels: 4096) }
                        Button("Плотный · 2 млн") { setQuality(faces: 2_000_000, spacing: 1.5, pixels: 4096, dense: true) }
                    }
                }
                Section("Геометрия") {
                    HStack {
                        Text("Цель по треугольникам")
                        Spacer()
                        TextField("Количество", text: Binding(get: { faceDraft }, set: {
                            faceDraft = $0
                            fillToTarget = true
                        }))
                            .keyboardType(.numberPad)
                            .multilineTextAlignment(.trailing)
                            .foregroundStyle(ScannerStyle.accent)
                    }
                    VStack(alignment: .leading) {
                        Text("Шаг сетки: \(edgeMM.formatted()) мм")
                        Slider(value: $edgeMM, in: 0.5...20, step: 0.5)
                            .accessibilityLabel("Шаг сетки в миллиметрах")
                    }
                    Toggle("Набрать заданную плотность", isOn: $fillToTarget)
                    Toggle("Объединять плоские участки", isOn: $optimizePlanes)
                    Toggle("Убирать фон при новом скане", isOn: $removeBackground)
                    Text("Режим плотности добавляет грани между замерами. Детали зависят от LiDAR. Объединение плоских участков и доступная память могут уменьшить итоговое число граней.")
                        .font(.footnote)
                        .foregroundStyle(ScannerStyle.muted)
                }
                Section("Текстура") {
                    Picker("Разрешение", selection: $texturePixels) {
                        Text("1K").tag(1024)
                        Text("2K").tag(2048)
                        Text("4K").tag(4096)
                    }
                    .pickerStyle(.segmented)
                }
            }
            .navigationTitle("Качество скана")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Готово") {
                        if let requestedFaces { targetFaces = requestedFaces }
                        showQuality = false
                        if result && !scanner.paused { scanner.reprocess(scanQuality) }
                    }
                    .disabled(requestedFaces == nil)
                }
            }
        }
        .navigationViewStyle(.stack)
    }

    private var requestedFaces: Int? {
        let trimmed = faceDraft.filter { !$0.isWhitespace && $0 != "," && $0 != "." }
        guard let count = Int(trimmed), count > 0 else { return nil }
        return count
    }

    private var scanQuality: ScanQuality {
        ScanQuality(targetFaces: targetFaces, edgeMM: edgeMM, texturePixels: texturePixels,
                    removeBackground: removeBackground, fillToTarget: fillToTarget, optimizePlanes: optimizePlanes)
    }

    private func openQuality() {
        faceDraft = String(targetFaces)
        showQuality = true
    }

    private func setQuality(faces: Int, spacing: Double, pixels: Int, dense: Bool = false) {
        faceDraft = String(faces)
        edgeMM = spacing
        texturePixels = pixels
        fillToTarget = dense
        if dense { optimizePlanes = false }
    }

    private func start(fresh: Bool) {
        if fresh { largeModel = false }
        Task { await scanner.start(width: Float(width), quality: scanQuality, fresh: fresh) }
    }
}
