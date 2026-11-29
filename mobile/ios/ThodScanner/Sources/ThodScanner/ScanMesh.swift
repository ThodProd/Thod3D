import ARKit
import SceneKit
import UIKit

struct ScanMesh: Sendable {
    struct Face: Sendable {
        let a: SIMD3<Float>
        let b: SIMD3<Float>
        let c: SIMD3<Float>
        let normal: SIMD3<Float>

        init?(_ a: SIMD3<Float>, _ b: SIMD3<Float>, _ c: SIMD3<Float>) {
            let cross = simd_cross(b - a, c - a)
            let length = simd_length(cross)
            guard length.isFinite, length > 1e-10 else { return nil }
            self.a = a
            self.b = b
            self.c = c
            normal = cross / length
        }
    }

    var triangles: [Face] = []

    init() {}

    init(frame: ARFrame, center: SIMD3<Float>, radius: Float) {
        let maxFaces = 180_000
        for case let anchor as ARMeshAnchor in frame.anchors {
            let mesh = anchor.geometry
            let source = mesh.vertices
            let faces = mesh.faces
            guard source.format == .float3, faces.indexCountPerPrimitive == 3,
                  [2, 4].contains(faces.bytesPerIndex) else { continue }
            let vertexBuffer = source.buffer.contents().advanced(by: source.offset)
            let points: [SIMD3<Float>?] = (0..<source.count).map { index in
                let address = vertexBuffer.advanced(by: index * source.stride)
                let world = anchor.transform * SIMD4<Float>(
                    address.loadUnaligned(as: Float.self),
                    address.loadUnaligned(fromByteOffset: 4, as: Float.self),
                    address.loadUnaligned(fromByteOffset: 8, as: Float.self), 1
                )
                let point = SIMD3(world.x, world.y, world.z) - center
                return abs(point.x) <= radius && abs(point.y) <= radius && abs(point.z) <= radius ? point : nil
            }
            let indices = faces.buffer.contents()
            func vertex(_ index: Int) -> SIMD3<Float>? {
                let offset = index * faces.bytesPerIndex
                let value = faces.bytesPerIndex == 2
                    ? Int(indices.loadUnaligned(fromByteOffset: offset, as: UInt16.self))
                    : Int(indices.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
                return points.indices.contains(value) ? points[value] : nil
            }
            for index in 0..<faces.count {
                let first = index * 3
                if let a = vertex(first), let b = vertex(first + 1), let c = vertex(first + 2),
                   let face = Face(a, b, c) {
                    triangles.append(face)
                    if triangles.count == maxFaces { return }
                }
            }
        }
    }

    @MainActor
    func geometry(overlay: Bool) -> SCNGeometry? {
        guard !triangles.isEmpty else { return nil }
        func vector(_ v: SIMD3<Float>) -> SCNVector3 { SCNVector3(v.x, v.y, v.z) }
        let vertices = triangles.flatMap { [vector($0.a), vector($0.b), vector($0.c)] }
        let normals = triangles.flatMap { face in Array(repeating: vector(face.normal), count: 3) }
        let indices = (0..<vertices.count).map(UInt32.init)
        let element = SCNGeometryElement(indices: indices, primitiveType: .triangles)
        let geometry = SCNGeometry(
            sources: [SCNGeometrySource(vertices: vertices), SCNGeometrySource(normals: normals)],
            elements: [element]
        )
        let material = SCNMaterial()
        material.diffuse.contents = UIColor.systemTeal
        material.isDoubleSided = true
        if overlay {
            material.fillMode = .lines
            material.lightingModel = .constant
            material.transparency = 0.75
        }
        geometry.materials = [material]
        return geometry
    }

    @MainActor
    func preview() -> SCNScene {
        let scene = SCNScene()
        scene.background.contents = UIColor.secondarySystemBackground
        guard let geometry = geometry(overlay: false) else { return scene }
        let model = SCNNode(geometry: geometry)
        scene.rootNode.addChildNode(model)
        let (lo, hi) = model.boundingBox
        let center = SCNVector3((lo.x + hi.x) / 2, (lo.y + hi.y) / 2, (lo.z + hi.z) / 2)
        let extent = max(hi.x - lo.x, hi.y - lo.y, hi.z - lo.z)
        model.position = SCNVector3(-center.x, -center.y, -center.z)
        let camera = SCNNode()
        camera.camera = SCNCamera()
        camera.camera?.zNear = 0.005
        camera.position = SCNVector3(0, 0, max(0.03, extent * 2.3))
        scene.rootNode.addChildNode(camera)
        return scene
    }

    func save() throws -> URL {
        guard !triangles.isEmpty else { throw CocoaError(.fileWriteUnknown) }
        let folder = documentsFolder()
        let tag = UUID().uuidString.prefix(6).lowercased()
        let name = "Скан-\(Date().formatted(.iso8601.year().month().day()))-\(tag).stl"
        let url = folder.appendingPathComponent(name)
        var bytes = Data(repeating: 0, count: 80)
        bytes.reserveCapacity(84 + triangles.count * 50)
        bytes.little(UInt32(triangles.count))
        for face in triangles {
            for (vector, scale) in [(face.normal, Float(1)), (face.a, 1000), (face.b, 1000), (face.c, 1000)] {
                // ARKit Y-up, Thod3D Z-up. STL coordinates use millimetres.
                bytes.little((vector.x * scale).bitPattern)
                bytes.little((-vector.z * scale).bitPattern)
                bytes.little((vector.y * scale).bitPattern)
            }
            bytes.little(UInt16(0))
        }
        try bytes.write(to: url, options: .atomic)
        return url
    }
}

private extension Data {
    mutating func little<T: FixedWidthInteger>(_ value: T) {
        var ordered = value.littleEndian
        Swift.withUnsafeBytes(of: &ordered) { append(contentsOf: $0) }
    }
}
