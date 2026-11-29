import ARKit
import CoreImage
import UIKit
import Vision

@MainActor
final class ScanCapture {
    let session = ARSession()
    let supportsDepth = ARWorldTrackingConfiguration.isSupported
        && ARWorldTrackingConfiguration.supportsFrameSemantics(.sceneDepth)
    let supportsMesh = ARWorldTrackingConfiguration.supportsSceneReconstruction(.mesh)
    private let images = CIContext()
    private var lastFrame: TimeInterval = -1
    private var keyframe: TimeInterval = -1
    private var meshFrame: TimeInterval = -1
    private var anchorCursor = 0
    private var sentAnchors = Set<UUID>()

    func start() {
        let config = ARWorldTrackingConfiguration()
        if supportsDepth { config.frameSemantics.insert(.sceneDepth) }
        if supportsMesh { config.sceneReconstruction = .mesh }
        session.run(config, options: [])
    }

    func resetStream() {
        lastFrame = -1
        keyframe = -1
        meshFrame = -1
        anchorCursor = 0
        sentAnchors.removeAll()
    }

    func scanCode() -> ScanLink? {
        guard let frame = session.currentFrame else { return nil }
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr]
        guard (try? VNImageRequestHandler(cvPixelBuffer: frame.capturedImage).perform([request])) != nil else {
            return nil
        }
        return request.results?.lazy.compactMap { $0.payloadStringValue.flatMap(ScanLink.init) }.first
    }

    func packets(poseSequence: UInt64) -> [(UInt8, Data)] {
        guard let frame = session.currentFrame, frame.timestamp > lastFrame,
              case .normal = frame.camera.trackingState else { return [] }
        lastFrame = frame.timestamp
        var packets: [(UInt8, Data)] = [(2, pose(frame))]
        if keyframe < 0 || frame.timestamp - keyframe >= 1, let jpeg = jpeg(frame) {
            var data = Data()
            data.little(poseSequence)
            data.append(jpeg)
            packets.append((4, data))
            keyframe = frame.timestamp
        }
        if let depth = frame.sceneDepth.flatMap({ depthPayload($0, poseSequence: poseSequence) }) {
            packets.append((3, depth))
        }
        if meshFrame < 0 || frame.timestamp - meshFrame >= 0.35,
           let anchor = meshUpdate(frame, version: UInt32(clamping: poseSequence)) {
            packets.append((5, anchor))
            meshFrame = frame.timestamp
        }
        return packets
    }

    private func pose(_ frame: ARFrame) -> Data {
        let camera = frame.camera
        let intrinsics = camera.intrinsics
        var data = Data()
        data.little(UInt64(frame.timestamp * 1_000_000))
        data.little(UInt32(camera.imageResolution.width))
        data.little(UInt32(camera.imageResolution.height))
        for value in [intrinsics.columns.0.x, intrinsics.columns.1.y, intrinsics.columns.2.x, intrinsics.columns.2.y] {
            data.float(value)
        }
        append(camera.transform, to: &data)
        return data
    }

    private func append(_ matrix: simd_float4x4, to data: inout Data) {
        for column in 0..<4 {
            for row in 0..<4 { data.float(matrix[column][row]) }
        }
    }

    private func jpeg(_ frame: ARFrame) -> Data? {
        let image = CIImage(cvPixelBuffer: frame.capturedImage)
        let scale = min(1, 640 / image.extent.width)
        let resized = image.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
        return images.jpegRepresentation(of: resized, colorSpace: CGColorSpaceCreateDeviceRGB())
    }

    private func depthPayload(_ depth: ARDepthData, poseSequence: UInt64) -> Data? {
        let map = depth.depthMap
        let width = CVPixelBufferGetWidth(map)
        let height = CVPixelBufferGetHeight(map)
        let format = CVPixelBufferGetPixelFormatType(map)
        guard width > 0, height > 0, width <= 2048, height <= 2048, width * height <= 1_048_576,
              [kCVPixelFormatType_DepthFloat32, kCVPixelFormatType_OneComponent32Float].contains(format),
              var raw = pixels(map, rowBytes: width * MemoryLayout<Float>.size) else { return nil }
        var confidence: UInt8 = 0
        if let map = depth.confidenceMap,
           CVPixelBufferGetWidth(map) == width, CVPixelBufferGetHeight(map) == height,
           let bytes = pixels(map, rowBytes: width), bytes.allSatisfy({ $0 <= 2 }) {
            confidence = 1
            raw.append(bytes)
        }
        var data = Data()
        data.little(poseSequence)
        data.little(UInt16(width))
        data.little(UInt16(height))
        data.append(contentsOf: [2, confidence, 0, 0])
        data.append(ScanWire.zstdFrame(raw))
        return data
    }

    private func pixels(_ buffer: CVPixelBuffer, rowBytes: Int) -> Data? {
        guard CVPixelBufferLockBaseAddress(buffer, .readOnly) == kCVReturnSuccess else { return nil }
        defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
        let stride = CVPixelBufferGetBytesPerRow(buffer)
        guard let base = CVPixelBufferGetBaseAddress(buffer), stride >= rowBytes else { return nil }
        var data = Data(capacity: rowBytes * CVPixelBufferGetHeight(buffer))
        for row in 0..<CVPixelBufferGetHeight(buffer) {
            data.append(base.advanced(by: row * stride).assumingMemoryBound(to: UInt8.self), count: rowBytes)
        }
        return data
    }

    private func meshUpdate(_ frame: ARFrame, version: UInt32) -> Data? {
        let anchors = frame.anchors.compactMap { $0 as? ARMeshAnchor }
        let current = Set(anchors.map(\.identifier))
        if let removed = sentAnchors.subtracting(current).first {
            sentAnchors.remove(removed)
            return anchorHeader(removed, version, 0, 0, matrix_identity_float4x4)
        }
        guard !anchors.isEmpty else { return nil }
        let anchor = anchors[anchorCursor % anchors.count]
        anchorCursor = (anchorCursor + 1) % anchors.count
        let geometry = anchor.geometry
        let vertices = geometry.vertices
        let normals = geometry.normals
        let faces = geometry.faces
        guard (1...65_536).contains(vertices.count), normals.count == vertices.count,
              (1...131_072).contains(faces.count), faces.indexCountPerPrimitive == 3,
              [2, 4].contains(faces.bytesPerIndex), vertices.format == .float3, normals.format == .float3 else {
            return nil
        }
        var data = anchorHeader(anchor.identifier, version, vertices.count, faces.count, anchor.transform)
        for source in [vertices, normals] {
            for index in 0..<source.count {
                let offset = source.offset + source.stride * index
                let raw = source.buffer.contents().advanced(by: offset)
                for component in 0..<3 {
                    let value = raw.loadUnaligned(fromByteOffset: component * 4, as: UInt32.self)
                    data.little(value)
                }
            }
        }
        let indices = faces.buffer.contents()
        for index in 0..<(faces.count * 3) {
            let offset = faces.bytesPerIndex * index
            let value = faces.bytesPerIndex == 2
                ? UInt32(indices.loadUnaligned(fromByteOffset: offset, as: UInt16.self))
                : indices.loadUnaligned(fromByteOffset: offset, as: UInt32.self)
            data.little(value)
        }
        sentAnchors.insert(anchor.identifier)
        return data
    }

    private func anchorHeader(_ id: UUID, _ version: UInt32, _ vertices: Int, _ faces: Int, _ matrix: simd_float4x4) -> Data {
        var uuid = id.uuid
        var data = withUnsafeBytes(of: &uuid) { Data($0) }
        data.little(version)
        data.little(UInt32(vertices))
        data.little(UInt32(faces))
        append(matrix, to: &data)
        return data
    }
}
