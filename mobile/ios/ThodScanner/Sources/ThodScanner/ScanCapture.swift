import ARKit
import AVFoundation
import SceneKit
import SwiftUI

@MainActor
final class ScanCapture: ObservableObject {
    @Published private(set) var scanning = false
    @Published private(set) var mesh = ScanMesh()
    @Published private(set) var status = "Нажмите «Начать сканирование»."
    @Published private(set) var scene = SCNScene()
    @Published private(set) var saving = false
    @Published private(set) var savedFile: URL?
    @Published private(set) var finishing = false

    let wireframe = SCNNode()
    private let wireMaterial = SCNMaterial()
    private var rawMesh = ScanMesh()
    private var liveMesh = ScanMesh()
    private var detail: ScanDetail = .standard

    let liveScene = SCNScene()
    let liveModel = SCNNode()
    private let liveCamera = SCNNode()

    let session = ARSession()
    private var colors = ScanColors()
    private var texture: ScanTexture?
    private var bake: Task<(ScanMesh, ScanTexture?), Never>?
    private var bakeRevision = 0
    private var samples: Task<Void, Never>?
    private var center: SIMD3<Float>?
    private var radius: Float = 0.35
    private var lastFrame: TimeInterval = -1

    init() {
        wireMaterial.diffuse.contents = UIColor(red: 0.44, green: 0.97, blue: 0.76, alpha: 1)
        wireMaterial.fillMode = .lines
        wireMaterial.lightingModel = .constant
        wireMaterial.transparency = 0.74
        wireMaterial.writesToDepthBuffer = false
        liveScene.background.contents = UIColor(red: 0.055, green: 0.08, blue: 0.12, alpha: 1)
        liveCamera.camera = SCNCamera()
        liveCamera.camera?.zNear = 0.005
        liveScene.rootNode.addChildNode(liveModel)
        liveScene.rootNode.addChildNode(liveCamera)
    }

    func start(width: Float, detail: ScanDetail, fresh: Bool) async {
        guard !scanning, !saving else { return }
        guard ARWorldTrackingConfiguration.supportsSceneReconstruction(.mesh),
              ARWorldTrackingConfiguration.supportsFrameSemantics(.sceneDepth) else {
            status = "Для 3D-сканирования нужен iPhone или iPad с LiDAR."
            return
        }
        guard await AVCaptureDevice.requestAccess(for: .video) else {
            status = "Разрешите доступ к камере в настройках iPhone."
            return
        }
        guard !Task.isCancelled, !scanning else { return }
        bake?.cancel()
        bakeRevision += 1
        finishing = false
        texture = nil
        scene = SCNScene()
        let config = ARWorldTrackingConfiguration()
        config.sceneReconstruction = .mesh
        config.frameSemantics = .sceneDepth
        if fresh {
            center = nil
            mesh = ScanMesh()
            rawMesh = ScanMesh()
            liveMesh = ScanMesh()
            self.detail = detail
            wireframe.geometry = nil
            colors = ScanColors()
            liveModel.geometry = nil
            radius = width / 2
            liveCamera.position = SCNVector3(radius * 0.95, radius * 0.8, radius * 3.5)
            liveCamera.look(at: SCNVector3Zero)
            lastFrame = -1
        }
        mesh = rawMesh
        session.run(config, options: fresh ? [.resetTracking, .removeExistingAnchors, .resetSceneReconstruction] : [])
        savedFile = nil
        scanning = true
        status = center == nil ? "Наведите прицел на предмет." : "Медленно обходите предмет."
        samples = Task {
            while !Task.isCancelled {
                sample()
                try? await Task.sleep(nanoseconds: 650_000_000)
            }
        }
    }

    func stop() {
        guard scanning else { return }
        samples?.cancel()
        samples = nil
        session.pause()
        scanning = false
        scene = ScanMesh.preview(liveMesh.geometry())
        guard let center, !mesh.triangles.isEmpty else {
            status = "Сетка пока пуста. Продолжите сканирование."
            return
        }
        let frames = colors.frames
        guard !frames.isEmpty else {
            status = "Можно повернуть и сохранить модель."
            return
        }
        let highDetail = detail == .high
        status = highDetail ? "Уточняем сетку по LiDAR и готовим текстуру…" : "Готовим текстуру…"
        finishing = true
        let snapshot = rawMesh
        let colorCache = colors
        let revision = bakeRevision
        let task = Task.detached(priority: .userInitiated) {
            var colorCache = colorCache
            var final = highDetail ? snapshot.refined(center: center, frames: frames) : snapshot
            if Task.isCancelled { return (snapshot, Optional<ScanTexture>.none) }
            colorCache.paint(&final, at: center, with: nil)
            return (final, ScanTexture(mesh: final, center: center, frames: frames))
        }
        bake = task
        Task {
            let (refined, result) = await task.value
            guard revision == bakeRevision else { return }
            mesh = refined
            texture = result
            scene = ScanMesh.preview(refined.geometry(texture: result))
            finishing = false
            bake = nil
            status = result == nil ? "Для текстуры снимите предмет с других сторон." : "Поверните модель, чтобы рассмотреть текстуру."
        }
    }

    private func sample() {
        guard let frame = session.currentFrame, frame.timestamp > lastFrame else { return }
        lastFrame = frame.timestamp
        guard case .normal = frame.camera.trackingState else {
            status = "Восстанавливаем отслеживание. Двигайте телефон медленнее."
            return
        }
        if center == nil { center = Self.target(frame) }
        guard let center else {
            status = "Наведите прицел на предмет с расстояния 30–200 см."
            return
        }
        let update = ScanMesh(frame: frame, center: center, radius: radius)
        guard !update.triangles.isEmpty else {
            status = "Медленно двигайте телефоном, чтобы LiDAR увидел поверхность."
            return
        }
        let colorFrame = ColorFrame(frame)
        if let colorFrame { colors.record(colorFrame) }
        rawMesh = update
        mesh = update
        var preview = update.sampled(upTo: 18_000)
        colors.paint(&preview, at: center, with: colorFrame)
        liveMesh = preview
        let geometry = preview.geometry()
        liveModel.geometry = geometry
        if let wire = geometry?.copy() as? SCNGeometry {
            wire.materials = [wireMaterial]
            wireframe.position = SCNVector3(center.x, center.y, center.z)
            wireframe.geometry = wire
        }
        if let colorFrame {
            let eye = colorFrame.position - center
            if simd_length_squared(eye) > 0.01 {
                let direction = simd_normalize(eye) * max(radius * 3, 0.36)
                liveCamera.position = SCNVector3(direction.x, direction.y, direction.z)
                liveCamera.look(at: SCNVector3Zero)
            }
        }
        status = "Медленно обходите предмет."
    }

    private static func target(_ frame: ARFrame) -> SIMD3<Float>? {
        guard let sample = frame.sceneDepth else { return nil }
        let map = sample.depthMap
        guard CVPixelBufferGetPixelFormatType(map) == kCVPixelFormatType_DepthFloat32,
              CVPixelBufferLockBaseAddress(map, .readOnly) == kCVReturnSuccess else { return nil }
        defer { CVPixelBufferUnlockBaseAddress(map, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddress(map) else { return nil }
        let x = CVPixelBufferGetWidth(map) / 2
        let y = CVPixelBufferGetHeight(map) / 2
        let stride = CVPixelBufferGetBytesPerRow(map)
        let values = (-1...1).flatMap { dy in
            (-1...1).map { dx in
                base.load(fromByteOffset: (y + dy) * stride + (x + dx) * 4, as: Float.self)
            }
        }.filter { $0.isFinite && (0.3...2.0).contains($0) }.sorted()
        guard values.count >= 5 else { return nil }
        let distance = values[values.count / 2]
        let intrinsics = frame.camera.intrinsics
        let cameraPoint = SIMD4<Float>(
            (Float(frame.camera.imageResolution.width) / 2 - intrinsics.columns.2.x) * distance / intrinsics.columns.0.x,
            -(Float(frame.camera.imageResolution.height) / 2 - intrinsics.columns.2.y) * distance / intrinsics.columns.1.y,
            -distance - 0.08, 1
        )
        let world = frame.camera.transform * cameraPoint
        return SIMD3(world.x, world.y, world.z)
    }

    func save(name: String) async {
        guard !scanning, !saving, !finishing, !mesh.triangles.isEmpty else { return }
        saving = true
        defer { saving = false }
        do {
            let snapshot = mesh
            let texture = texture
            let file = try await Task.detached(priority: .userInitiated) {
                try ModelFile.save(snapshot, texture: texture, name: name)
            }.value
            savedFile = file
            status = "Модель сохранена в «Мои модели»."
        } catch {
            status = "Не удалось сохранить модель: \(error.localizedDescription)"
        }
    }
}

struct CameraPreview: UIViewRepresentable {
    let session: ARSession
    var wireframe: SCNNode? = nil
    var showWireframe = true

    func makeUIView(context: Context) -> ARSCNView {
        let view = ARSCNView()
        view.session = session
        view.preferredFramesPerSecond = 30
        if let wireframe { view.scene.rootNode.addChildNode(wireframe) }
        return view
    }

    func updateUIView(_ view: ARSCNView, context: Context) {
        wireframe?.isHidden = !showWireframe
    }
}
