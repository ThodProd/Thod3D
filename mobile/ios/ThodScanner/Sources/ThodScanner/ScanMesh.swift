import ARKit
import SceneKit
import UIKit

struct ScanMesh: Sendable {
    struct Face: Sendable {
        let a: SIMD3<Float>
        let b: SIMD3<Float>
        let c: SIMD3<Float>
        let normal: SIMD3<Float>
        var color: SIMD3<Float>? = nil
        var center: SIMD3<Float> { (a + b + c) / 3 }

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
    func geometry(texture: ScanTexture? = nil) -> SCNGeometry? {
        guard !triangles.isEmpty else { return nil }
        func vector(_ v: SIMD3<Float>) -> SCNVector3 { SCNVector3(v.x, v.y, v.z) }
        let vertices = triangles.flatMap { [vector($0.a), vector($0.b), vector($0.c)] }
        let normals = triangles.flatMap { Array(repeating: vector($0.normal), count: 3) }
        var sources = [SCNGeometrySource(vertices: vertices), SCNGeometrySource(normals: normals)]
        if let texture {
            let uv = triangles.indices.flatMap(texture.coordinates)
            sources.append(SCNGeometrySource(textureCoordinates: uv.map { CGPoint(x: CGFloat($0.x), y: CGFloat($0.y)) }))
        } else {
            let rgb = triangles.flatMap { face in
                let color = face.color ?? ScanTexture.neutral
                return Array(repeating: [color.x, color.y, color.z, 1], count: 3).flatMap { $0 }
            }
            let colors = rgb.withUnsafeBytes { Data($0) }
            sources.append(SCNGeometrySource(data: colors, semantic: .color, vectorCount: vertices.count,
                                             usesFloatComponents: true, componentsPerVector: 4,
                                             bytesPerComponent: 4, dataOffset: 0, dataStride: 16))
        }
        return Self.geometry(sources: sources, vertexCount: vertices.count, jpeg: texture?.jpeg)
    }

    @MainActor
    static func geometry(sources: [SCNGeometrySource], vertexCount: Int, jpeg: Data?) -> SCNGeometry {
        let indices = (0..<vertexCount).map(UInt32.init)
        let element = SCNGeometryElement(indices: indices, primitiveType: .triangles)
        let geometry = SCNGeometry(sources: sources, elements: [element])
        let material = SCNMaterial()
        if let jpeg, let image = UIImage(data: jpeg) {
            material.diffuse.contents = image
        } else {
            material.diffuse.contents = UIColor.white
        }
        material.diffuse.mipFilter = .none
        material.lightingModel = .lambert
        material.isDoubleSided = true
        geometry.materials = [material]
        return geometry
    }

    @MainActor
    static func preview(_ geometry: SCNGeometry?) -> SCNScene {
        let scene = SCNScene()
        scene.background.contents = UIColor(red: 0.055, green: 0.08, blue: 0.12, alpha: 1)
        guard let geometry else { return scene }
        let model = SCNNode(geometry: geometry)
        scene.rootNode.addChildNode(model)
        let (lo, hi) = model.boundingBox
        let center = SCNVector3((lo.x + hi.x) / 2, (lo.y + hi.y) / 2, (lo.z + hi.z) / 2)
        let extent = max(hi.x - lo.x, hi.y - lo.y, hi.z - lo.z)
        model.position = SCNVector3(-center.x, -center.y, -center.z)
        let camera = SCNNode()
        camera.camera = SCNCamera()
        camera.camera?.zNear = 0.005
        camera.position = SCNVector3(extent * 0.8, extent * 0.65, max(0.03, extent * 2.0))
        camera.look(at: SCNVector3Zero)
        scene.rootNode.addChildNode(camera)
        return scene
    }
}
