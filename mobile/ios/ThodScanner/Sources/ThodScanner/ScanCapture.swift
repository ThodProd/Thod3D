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
    @Published private(set) var saved = false

    let session = ARSession()
    let overlay = SCNNode()
    private var samples: Task<Void, Never>?
    private var center: SIMD3<Float>?
    private var radius: Float = 0.35
    private var lastFrame: TimeInterval = -1

    func start(width: Float, fresh: Bool) async {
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
        let config = ARWorldTrackingConfiguration()
        config.sceneReconstruction = .mesh
        config.frameSemantics = .sceneDepth
        if fresh {
            center = nil
            mesh = ScanMesh()
            overlay.geometry = nil
            radius = width / 2
            lastFrame = -1
        }
        session.run(config, options: fresh ? [.resetTracking, .removeExistingAnchors, .resetSceneReconstruction] : [])
        saved = false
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
        scene = mesh.preview()
        status = mesh.triangles.isEmpty ? "Сетка пока пуста. Продолжите сканирование." : "Поверните модель, чтобы проверить результат."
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
        mesh = update
        overlay.position = SCNVector3(center.x, center.y, center.z)
        overlay.geometry = mesh.geometry(overlay: true)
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

    func save() async {
        guard !scanning, !saving, !mesh.triangles.isEmpty else { return }
        saving = true
        defer { saving = false }
        do {
            let snapshot = mesh
            let file = try await Task.detached(priority: .userInitiated) { try snapshot.save() }.value
            saved = true
            status = "Сохранено: \(file.lastPathComponent)"
        } catch {
            status = "Не удалось сохранить модель: \(error.localizedDescription)"
        }
    }
}

struct CameraPreview: UIViewRepresentable {
    let session: ARSession
    var overlay: SCNNode? = nil

    func makeUIView(context: Context) -> ARSCNView {
        let view = ARSCNView()
        view.session = session
        if let overlay { view.scene.rootNode.addChildNode(overlay) }
        return view
    }

    func updateUIView(_ view: ARSCNView, context: Context) {}
}
