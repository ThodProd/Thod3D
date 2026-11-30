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
    @Published private(set) var targetLocked = false

    let wireframe = SCNNode()
    private let wireMaterial = SCNMaterial()
    private let surfaceMaterial = SCNMaterial()
    private let wires = SCNNode()
    private let surface = SCNNode()
    private var rawMesh = ScanMesh()
    private var liveMesh = ScanMesh()
    private var quality = ScanQuality()
    private var captureBudget = 350_000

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
        wireMaterial.diffuse.contents = UIColor(red: 0.72, green: 1, blue: 0.22, alpha: 1)
        wireMaterial.fillMode = .lines
        wireMaterial.lightingModel = .constant
        wireMaterial.isDoubleSided = true
        wireMaterial.writesToDepthBuffer = false
        surfaceMaterial.diffuse.contents = UIColor(red: 0.025, green: 0.16, blue: 0.09, alpha: 1)
        surfaceMaterial.lightingModel = .constant
        surfaceMaterial.transparency = 0.34
        surfaceMaterial.isDoubleSided = true
        surfaceMaterial.writesToDepthBuffer = true
        surface.renderingOrder = 5
        wires.renderingOrder = 6
        wireframe.addChildNode(surface)
        wireframe.addChildNode(wires)
        liveScene.background.contents = UIColor(red: 0.055, green: 0.08, blue: 0.12, alpha: 1)
        liveCamera.camera = SCNCamera()
        liveCamera.camera?.zNear = 0.005
        liveScene.rootNode.addChildNode(liveModel)
        liveScene.rootNode.addChildNode(liveCamera)
    }

    func start(width: Float, quality: ScanQuality, fresh: Bool) async {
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
        config.frameSemantics = .sceneDepth
        if fresh {
            center = nil
            mesh = ScanMesh()
            rawMesh = ScanMesh()
            liveMesh = ScanMesh()
            self.quality = quality
            captureBudget = quality.availableFaces
            targetLocked = false
            wires.geometry = nil
            surface.geometry = nil
            colors = ScanColors()
            liveModel.geometry = nil
            radius = width / 2
            liveCamera.position = SCNVector3(radius * 0.95, radius * 0.8, radius * 3.5)
            liveCamera.look(at: SCNVector3Zero)
            lastFrame = -1
        }
        if self.quality.removeBackground && ARWorldTrackingConfiguration.supportsSceneReconstruction(.meshWithClassification) {
            config.sceneReconstruction = .meshWithClassification
        } else {
            config.sceneReconstruction = .mesh
        }
        mesh = rawMesh
        session.run(config, options: fresh ? [.resetTracking, .removeExistingAnchors, .resetSceneReconstruction] : [])
        savedFile = nil
        scanning = true
        status = center == nil ? "Наведите прицел на предмет и зафиксируйте его." : "Медленно обходите предмет."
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
        let budget = min(captureBudget, quality.availableFaces)
        let spacing = quality.edgeMM
        let pixels = quality.texturePixels
        let memoryLimited = budget < quality.targetFaces
        status = "Уточняем сетку по LiDAR и готовим текстуру…"
        finishing = true
        let snapshot = rawMesh
        let colorCache = colors
        let revision = bakeRevision
        let task = Task.detached(priority: .userInitiated) {
            var colorCache = colorCache
            var base = snapshot
            colorCache.paint(&base, at: center, with: nil)
            let final = base.refined(center: center, frames: frames, maxFaces: budget, edgeMM: spacing)
            if Task.isCancelled { return (snapshot, Optional<ScanTexture>.none) }
            let texture = ScanTexture(mesh: base, center: center, frames: frames, pixels: pixels)
            return (final, texture)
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
            if result == nil {
                status = "Для текстуры снимите предмет с других сторон."
            } else if memoryLimited && refined.triangles.count >= budget {
                status = "Число граней ограничила свободная память iPhone."
            } else {
                status = "Поверните модель, чтобы рассмотреть текстуру."
            }
        }
    }

    private func sample() {
        guard let frame = session.currentFrame, frame.timestamp > lastFrame else { return }
        lastFrame = frame.timestamp
        guard case .normal = frame.camera.trackingState else {
            status = "Восстанавливаем отслеживание. Двигайте телефон медленнее."
            return
        }
        guard let center else {
            status = "Наведите прицел на предмет и зафиксируйте его."
            return
        }
        let update = ScanMesh(frame: frame, center: center, radius: radius, maxFaces: captureBudget,
                              removeBackground: quality.removeBackground)
        guard !update.triangles.isEmpty else {
            status = "Медленно двигайте телефоном, чтобы LiDAR увидел поверхность."
            return
        }
        let colorWidth = quality.texturePixels >= 4096 ? 1280 : quality.texturePixels >= 2048 ? 960 : 640
        let colorFrame = ColorFrame(frame, colorWidth: colorWidth)
        if let colorFrame { colors.record(colorFrame) }
        rawMesh = update
        mesh = update
        var preview = update.sampled(upTo: 18_000)
        colors.paint(&preview, at: center, with: colorFrame)
        liveMesh = preview
        let geometry = preview.geometry()
        liveModel.geometry = geometry
        if let geometry {
            let sources = geometry.sources(for: .vertex)
            let wire = SCNGeometry(sources: sources, elements: geometry.elements)
            wire.materials = [wireMaterial]
            let fill = SCNGeometry(sources: sources, elements: geometry.elements)
            fill.materials = [surfaceMaterial]
            wireframe.position = SCNVector3(center.x, center.y, center.z)
            wires.geometry = wire
            surface.geometry = fill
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

    func lockTarget() {
        guard scanning, center == nil, let frame = session.currentFrame,
              case .normal = frame.camera.trackingState,
              let target = Self.target(frame, inset: radius * 0.32) else {
            status = "Наведитесь на поверхность предмета с расстояния от 30 см и повторите."
            return
        }
        center = target
        targetLocked = true
        lastFrame = -1
        sample()
    }

    private static func target(_ frame: ARFrame, inset: Float) -> SIMD3<Float>? {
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
            -distance - inset, 1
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
