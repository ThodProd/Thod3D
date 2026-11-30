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
        var patch: TexturePatch? = nil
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

    init(frame: ARFrame, center: SIMD3<Float>, radius: Float, maxFaces: Int, removeBackground: Bool) {
        let radiusSquared = radius * radius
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
                return point.x.isFinite && point.y.isFinite && point.z.isFinite ? point : nil
            }
            let indices = faces.buffer.contents()
            func vertex(_ index: Int) -> SIMD3<Float>? {
                let offset = index * faces.bytesPerIndex
                let value = faces.bytesPerIndex == 2
                    ? Int(indices.loadUnaligned(fromByteOffset: offset, as: UInt16.self))
                    : Int(indices.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
                return points.indices.contains(value) ? points[value] : nil
            }
            let classes = removeBackground ? mesh.classification : nil
            for index in 0..<faces.count {
                if let classes, index < classes.count {
                    let offset = classes.offset + index * classes.stride
                    let code = classes.buffer.contents().load(fromByteOffset: offset, as: UInt8.self)
                    switch ARMeshClassification(rawValue: Int(code)) {
                    case .wall?, .floor?, .ceiling?, .table?, .seat?, .window?, .door?: continue
                    default: break
                    }
                }
                let first = index * 3
                guard let a = vertex(first), let b = vertex(first + 1), let c = vertex(first + 2) else { continue }
                if max(simd_length_squared(a), simd_length_squared(b), simd_length_squared(c)) <= radiusSquared {
                    if let face = Face(a, b, c) { triangles.append(face) }
                } else {
                    let low = simd_min(a, simd_min(b, c))
                    let high = simd_max(a, simd_max(b, c))
                    let nearest = simd_max(low, simd_max(-high, SIMD3<Float>.zero))
                    guard simd_length_squared(nearest) <= radiusSquared else { continue }
                    let clipped = Self.clipToVolume([a, b, c], radius: radius)
                    for corner in 1..<max(1, clipped.count - 1) {
                        guard triangles.count < maxFaces else { return }
                        if let face = Face(clipped[0], clipped[corner], clipped[corner + 1]) { triangles.append(face) }
                    }
                }
                if triangles.count >= maxFaces { return }
            }
        }
    }

    private static let cropNormals: [SIMD3<Float>] = [
        SIMD3(1, 0, 0), SIMD3(-1, 0, 0), SIMD3(0, 1, 0), SIMD3(0, -1, 0), SIMD3(0, 0, 1), SIMD3(0, 0, -1)
    ] + [-1.0, 1.0].flatMap { x in
        [-1.0, 1.0].flatMap { y in
            [-1.0, 1.0].map { z in simd_normalize(SIMD3(Float(x), Float(y), Float(z))) }
        }
    }

    private static func clipToVolume(_ triangle: [SIMD3<Float>], radius: Float) -> [SIMD3<Float>] {
        var polygon = triangle
        for normal in cropNormals {
            guard var previous = polygon.last else { break }
            var distance = simd_dot(previous, normal) - radius
            var next: [SIMD3<Float>] = []
            for point in polygon {
                let current = simd_dot(point, normal) - radius
                if (distance <= 0) != (current <= 0) {
                    next.append(previous + (point - previous) * (distance / (distance - current)))
                }
                if current <= 0 { next.append(point) }
                previous = point
                distance = current
            }
            polygon = next
        }
        return polygon
    }

    func sampled(upTo limit: Int) -> ScanMesh {
        guard triangles.count > limit else { return self }
        var sample = ScanMesh()
        sample.triangles.reserveCapacity(limit)
        for index in 0..<limit {
            sample.triangles.append(triangles[index * triangles.count / limit])
        }
        return sample
    }

    @MainActor
    func geometry(texture: ScanTexture? = nil) -> SCNGeometry? {
        guard !triangles.isEmpty else { return nil }
        let count = triangles.count * 3
        let stride = texture == nil ? 40 : 32
        var data = Data(count: count * stride)
        data.withUnsafeMutableBytes { raw in
            let floats = raw.bindMemory(to: Float.self)
            let width = stride / 4
            var offset = 0
            for (index, face) in triangles.enumerated() {
                let uv = texture?.coordinates(for: face.patch ?? TexturePatch(index: index))
                let color = face.color ?? ScanTexture.neutral
                for corner in 0..<3 {
                    let point = corner == 0 ? face.a : corner == 1 ? face.b : face.c
                    floats[offset] = point.x
                    floats[offset + 1] = point.y
                    floats[offset + 2] = point.z
                    floats[offset + 3] = face.normal.x
                    floats[offset + 4] = face.normal.y
                    floats[offset + 5] = face.normal.z
                    if let uv {
                        floats[offset + 6] = uv[corner].x
                        floats[offset + 7] = uv[corner].y
                    } else {
                        floats[offset + 6] = color.x
                        floats[offset + 7] = color.y
                        floats[offset + 8] = color.z
                        floats[offset + 9] = 1
                    }
                    offset += width
                }
            }
        }
        func source(_ semantic: SCNGeometrySource.Semantic, _ components: Int, _ offset: Int) -> SCNGeometrySource {
            SCNGeometrySource(data: data, semantic: semantic, vectorCount: count,
                              usesFloatComponents: true, componentsPerVector: components,
                              bytesPerComponent: 4, dataOffset: offset, dataStride: stride)
        }
        let finish = texture == nil ? source(.color, 4, 24) : source(.texcoord, 2, 24)
        return Self.geometry(sources: [source(.vertex, 3, 0), source(.normal, 3, 12), finish],
                             vertexCount: count, jpeg: texture?.jpeg)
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
