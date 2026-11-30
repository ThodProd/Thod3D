import ARKit
import AVFoundation
import SceneKit
import SwiftUI

@MainActor
final class ScanCapture: ObservableObject {
    @Published private(set) var scanning = false
    @Published private(set) var paused = false
    @Published private(set) var torchOn = false
    @Published private(set) var mesh = ScanMesh()
    @Published private(set) var status = "Нажмите «Начать сканирование»."
    @Published private(set) var scene = SCNScene()
    @Published private(set) var saving = false
    @Published private(set) var savedFile: URL?
    @Published private(set) var finishing = false
    @Published private(set) var targetReady = false

    let wireframe = SCNNode()
    private let wireMaterial = SCNMaterial()
    private let surfaceMaterial = SCNMaterial()
    private let wires = SCNNode()
    private let surface = SCNNode()
    private var rawMesh = ScanMesh()
    private var liveMesh = ScanMesh()
    private var outputPreview = ScanMesh()
    private var quality = ScanQuality()
    private var captureBudget = 350_000

    let liveScene = SCNScene()
    let liveModel = SCNNode()
    private let liveCamera = SCNNode()

    let session = ARSession()
    private var colors = ScanColors()
    private var texture: ScanTexture?
    private var bake: Task<(RefinedScan, ScanTexture?), Never>?
    private var bakeRevision = 0
    private var samples: Task<Void, Never>?
    private var center: SIMD3<Float>?
    private var targetCandidate: SIMD3<Float>?
    private var radius: Float = 0.35
    private var lastFrame: TimeInterval = -1
    private var restoreTorch = false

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
        let revision = bakeRevision
        guard await AVCaptureDevice.requestAccess(for: .video) else {
            status = "Разрешите доступ к камере в настройках iPhone."
            return
        }
        guard !Task.isCancelled, !scanning, revision == bakeRevision else { return }
        stopProcessing()
        let config = ARWorldTrackingConfiguration()
        config.frameSemantics = .sceneDepth
        if fresh {
            clearScan()
            self.quality = quality
            captureBudget = quality.availableFaces
            radius = width / 2
            liveCamera.position = SCNVector3(radius * 0.95, radius * 0.8, radius * 3.5)
            liveCamera.look(at: SCNVector3Zero)
        }
        if self.quality.removeBackground && ARWorldTrackingConfiguration.supportsSceneReconstruction(.meshWithClassification) {
            config.sceneReconstruction = .meshWithClassification
        } else {
            config.sceneReconstruction = .mesh
        }
        mesh = rawMesh
        session.run(config, options: fresh ? [.resetTracking, .removeExistingAnchors, .resetSceneReconstruction] : [])
        savedFile = nil
        paused = false
        scanning = true
        status = center == nil ? "Наведите прицел на предмет." : "Медленно обходите предмет."
        samples = Task {
            while !Task.isCancelled {
                sample()
                try? await Task.sleep(nanoseconds: 650_000_000)
            }
        }
    }

    func cancel() {
        guard scanning || paused || (savedFile == nil && !mesh.triangles.isEmpty), !saving else { return }
        pauseCamera()
        stopProcessing()
        paused = false
        clearScan()
        status = "Сканирование отменено."
    }

    private func pauseCamera() {
        samples?.cancel()
        samples = nil
        if torchOn { setTorch(false) }
        session.pause()
        torchOn = false
        scanning = false
    }

    private func stopProcessing() {
        bake?.cancel()
        bake = nil
        bakeRevision += 1
        finishing = false
        texture = nil
        scene = SCNScene()
    }

    private func clearScan() {
        center = nil
        targetCandidate = nil
        targetReady = false
        restoreTorch = false
        lastFrame = -1
        mesh = ScanMesh()
        rawMesh = ScanMesh()
        liveMesh = ScanMesh()
        outputPreview = ScanMesh()
        colors = ScanColors()
        wires.geometry = nil
        surface.geometry = nil
        liveModel.geometry = nil
    }

    func pause() {
        guard scanning else { return }
        restoreTorch = torchOn
        pauseCamera()
        paused = true
        scene = ScanMesh.preview(liveMesh.geometry())
        status = liveMesh.triangles.isEmpty
            ? "Сканирование на паузе."
            : "Сканирование на паузе. Модель можно покрутить."
    }

    var supportsTorch: Bool { torchDevice()?.hasTorch == true }

    func toggleTorch() {
        guard scanning else { return }
        setTorch(!torchOn)
    }

    private func torchDevice() -> AVCaptureDevice? {
        if #available(iOS 16, *),
           let device = ARWorldTrackingConfiguration.configurableCaptureDeviceForPrimaryCamera, device.hasTorch {
            return device
        }
        return AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back)
    }

    private func setTorch(_ enabled: Bool) {
        let mode: AVCaptureDevice.TorchMode = enabled ? .on : .off
        guard let device = torchDevice(), device.hasTorch,
              device.isTorchModeSupported(mode), !enabled || device.isTorchAvailable else {
            if enabled { status = "Фонарик сейчас недоступен." }
            return
        }
        do {
            try device.lockForConfiguration()
            defer { device.unlockForConfiguration() }
            if enabled {
                try device.setTorchModeOn(level: 0.65)
            } else {
                device.torchMode = .off
            }
            torchOn = enabled
        } catch {
            if enabled { status = "Не удалось включить фонарик." }
        }
    }

    func stop() {
        guard scanning || paused else { return }
        pauseCamera()
        paused = false
        restoreTorch = false
        buildResult()
    }

    func reprocess(_ requested: ScanQuality) {
        guard !scanning, !paused, !saving, !rawMesh.triangles.isEmpty, requested != quality else { return }
        // The capture crop and background filter were chosen when the scan began.
        var requested = requested
        requested.removeBackground = quality.removeBackground
        quality = requested
        savedFile = nil
        stopProcessing()
        buildResult()
    }

    private func buildResult() {
        scene = ScanMesh.preview(liveMesh.geometry())
        guard let center, !rawMesh.triangles.isEmpty else {
            status = "Сетка пока пуста. Продолжите сканирование."
            return
        }
        let frames = colors.frames
        let textureFrames = colors.textureFrames
        let budget = quality.availableFaces
        let outputQuality = quality
        let memoryLimited = budget < quality.targetFaces
        status = "Уточняем сетку по LiDAR и готовим текстуру…"
        finishing = true
        let snapshot = rawMesh
        let colorCache = colors
        let revision = bakeRevision
        let task = Task.detached(priority: .userInitiated) {
            var colorCache = colorCache
            var base = snapshot.alignedToDepth(center: center, frames: frames, maximum: 0.010)
            colorCache.paint(&base, at: center, with: nil)
            if outputQuality.optimizePlanes {
                base = base.mergingPlanarFans().mergingPlanarFans()
            }
            let result = base.refined(center: center, frames: frames, budget: budget, quality: outputQuality)
            if Task.isCancelled { return (result, Optional<ScanTexture>.none) }
            let texture = ScanTexture(mesh: base, refined: result.mesh, center: center,
                                      frames: textureFrames, pixels: outputQuality.texturePixels)
            return (result, texture)
        }
        bake = task
        Task {
            let (refined, result) = await task.value
            guard revision == bakeRevision else { return }
            mesh = refined.mesh
            outputPreview = refined.preview
            texture = result
            scene = ScanMesh.preview(refined.preview.geometry(texture: result))
            finishing = false
            bake = nil
            if memoryLimited && outputQuality.fillToTarget && refined.mesh.triangles.count >= max(1, budget - 2) {
                status = "iPhone ограничил плотность по доступной памяти."
            } else if result == nil {
                status = "Сетка готова. Для текстуры снимите предмет с других сторон."
            } else if outputQuality.fillToTarget && refined.mesh.triangles.count < budget && outputQuality.optimizePlanes {
                status = "Плоские участки оставлены с облегчённой сеткой."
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
        if restoreTorch {
            restoreTorch = false
            setTorch(true)
        }
        guard let center = center ?? findTarget(in: frame) else { return }
        let update = ScanMesh(frame: frame, center: center, radius: radius, maxFaces: captureBudget,
                              removeBackground: quality.removeBackground)
        guard !update.triangles.isEmpty else {
            status = "Медленно двигайте телефоном, чтобы LiDAR увидел поверхность."
            return
        }
        let colorWidth = quality.texturePixels >= 4096 ? 1280 : quality.texturePixels >= 2048 ? 960 : 640
        let colorFrame = ColorFrame(frame, colorWidth: colorWidth)
        let revisit = colorFrame.flatMap { colors.record($0, center: center, radius: radius) }
        rawMesh = update
        mesh = update
        var preview = update.sampled(upTo: 18_000)
            .alignedToDepth(center: center, frames: colors.previewDepth, maximum: 0.008)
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
        status = revisit.map { "Уточняем этот участок · \($0.count) замеров" }
            ?? "Медленно обходите предмет. Задержитесь на участках, которые нужно уточнить."
    }

    private func findTarget(in frame: ARFrame) -> SIMD3<Float>? {
        guard let target = Self.target(frame, inset: radius * 0.32) else {
            targetCandidate = nil
            status = "Наведите прицел на предмет с расстояния от 30 см."
            return nil
        }
        guard let previous = targetCandidate,
              simd_distance(previous, target) < max(0.020, radius * 0.35) else {
            targetCandidate = target
            status = "Определяем область захвата…"
            return nil
        }
        let point = (previous + target) / 2
        center = point
        targetCandidate = nil
        targetReady = true
        return point
    }

    private static func target(_ frame: ARFrame, inset: Float) -> SIMD3<Float>? {
        guard let sample = frame.sceneDepth else { return nil }
        let map = sample.depthMap
        guard [kCVPixelFormatType_DepthFloat32, kCVPixelFormatType_OneComponent32Float]
                  .contains(CVPixelBufferGetPixelFormatType(map)),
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
            let preview = outputPreview
            let texture = texture
            let file = try await Task.detached(priority: .userInitiated) {
                try ModelFile.save(snapshot, preview: preview, texture: texture, name: name)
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
