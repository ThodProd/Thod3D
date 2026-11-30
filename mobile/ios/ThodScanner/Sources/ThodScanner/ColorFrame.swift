import ARKit

struct ColorFrame: Sendable {
    struct Projection {
        let uv: SIMD2<Float>
        let depth: Float
    }

    let position: SIMD3<Float>
    let direction: SIMD3<Float>
    private let view: simd_float4x4
    private let focal: SIMD2<Float>
    private let principal: SIMD2<Float>
    private let width: Int
    private let height: Int
    private let pixels: [SIMD3<UInt8>]
    private let fullRange: Bool
    private let depthWidth: Int
    private let depthHeight: Int
    private let depths: [Float]

    init?(_ frame: ARFrame, colorWidth: Int) {
        let camera = frame.camera
        let image = frame.capturedImage
        guard let depth = frame.sceneDepth?.depthMap,
              CVPixelBufferGetPlaneCount(image) == 2,
              CVPixelBufferGetPixelFormatType(depth) == kCVPixelFormatType_DepthFloat32,
              CVPixelBufferLockBaseAddress(image, .readOnly) == kCVReturnSuccess else { return nil }
        defer { CVPixelBufferUnlockBaseAddress(image, .readOnly) }
        guard CVPixelBufferLockBaseAddress(depth, .readOnly) == kCVReturnSuccess else { return nil }
        defer { CVPixelBufferUnlockBaseAddress(depth, .readOnly) }
        guard let luma = CVPixelBufferGetBaseAddressOfPlane(image, 0),
              let chroma = CVPixelBufferGetBaseAddressOfPlane(image, 1),
              let depthBase = CVPixelBufferGetBaseAddress(depth) else { return nil }
        let fullRange = CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        let sourceWidth = CVPixelBufferGetWidthOfPlane(image, 0)
        let sourceHeight = CVPixelBufferGetHeightOfPlane(image, 0)
        let lumaStride = CVPixelBufferGetBytesPerRowOfPlane(image, 0)
        let chromaStride = CVPixelBufferGetBytesPerRowOfPlane(image, 1)
        let w = min(colorWidth, sourceWidth)
        let h = max(1, w * sourceHeight / sourceWidth)
        var ycbcr = [SIMD3<UInt8>]()
        ycbcr.reserveCapacity(w * h)
        for y in 0..<h {
            let row = y * sourceHeight / h
            for x in 0..<w {
                let column = x * sourceWidth / w
                let uv = row / 2 * chromaStride + column / 2 * 2
                ycbcr.append(SIMD3(luma.load(fromByteOffset: row * lumaStride + column, as: UInt8.self),
                                   chroma.load(fromByteOffset: uv, as: UInt8.self),
                                   chroma.load(fromByteOffset: uv + 1, as: UInt8.self)))
            }
        }
        let dw = CVPixelBufferGetWidth(depth)
        let dh = CVPixelBufferGetHeight(depth)
        let depthStride = CVPixelBufferGetBytesPerRow(depth)
        var values = [Float]()
        values.reserveCapacity(dw * dh)
        for row in 0..<dh {
            let line = depthBase.advanced(by: row * depthStride).assumingMemoryBound(to: Float.self)
            values.append(contentsOf: UnsafeBufferPointer(start: line, count: dw))
        }

        let transform = camera.transform
        position = SIMD3(transform.columns.3.x, transform.columns.3.y, transform.columns.3.z)
        direction = -SIMD3(transform.columns.2.x, transform.columns.2.y, transform.columns.2.z)
        view = transform.inverse
        let size = SIMD2(Float(camera.imageResolution.width), Float(camera.imageResolution.height))
        focal = SIMD2(camera.intrinsics.columns.0.x, camera.intrinsics.columns.1.y) / size
        principal = SIMD2(camera.intrinsics.columns.2.x, camera.intrinsics.columns.2.y) / size
        width = w
        height = h
        pixels = ycbcr
        self.fullRange = fullRange
        depthWidth = dw
        depthHeight = dh
        depths = values
    }

    func project(_ point: SIMD3<Float>, checkDepth: Bool = true) -> Projection? {
        let local = view * SIMD4(point.x, point.y, point.z, 1)
        let z = -local.z
        guard z > 0.1 else { return nil }
        let uv = SIMD2(local.x, -local.y) / z * focal + principal
        guard uv.x >= 0, uv.x < 1, uv.y >= 0, uv.y < 1 else { return nil }
        if checkDepth {
            let x = Int(uv.x * Float(depthWidth))
            let y = Int(uv.y * Float(depthHeight))
            let measured = depths[y * depthWidth + x]
            guard measured.isFinite, abs(measured - z) <= max(0.035, z * 0.04) else { return nil }
        }
        return Projection(uv: uv, depth: z)
    }

    func surfaceOffset(at point: SIMD3<Float>, normal: SIMD3<Float>) -> (offset: Float, weight: Float)? {
        guard let projection = project(point, checkDepth: false) else { return nil }
        let ray = point - position
        let incidence = abs(simd_dot(normal, simd_normalize(ray)))
        guard incidence >= 0.35, depthWidth >= 2, depthHeight >= 2 else { return nil }
        let x = max(0, min(Float(depthWidth - 1), projection.uv.x * Float(depthWidth) - 0.5))
        let y = max(0, min(Float(depthHeight - 1), projection.uv.y * Float(depthHeight) - 0.5))
        let column = min(Int(x), depthWidth - 2)
        let row = min(Int(y), depthHeight - 2)
        let index = row * depthWidth + column
        let a = depths[index], b = depths[index + 1]
        let c = depths[index + depthWidth], d = depths[index + depthWidth + 1]
        guard a.isFinite, b.isFinite, c.isFinite, d.isFinite,
              min(a, b, c, d) > 0.1,
              max(a, b, c, d) - min(a, b, c, d) < max(0.025, projection.depth * 0.035) else { return nil }
        let u = x - Float(column), v = y - Float(row)
        let depth = (a + (b - a) * u) * (1 - v) + (c + (d - c) * u) * v
        let offset = (depth - projection.depth) * simd_dot(ray, normal) / projection.depth
        let weight = incidence * incidence / max(0.1, projection.depth * projection.depth)
        return (offset, weight)
    }

    func color(at uv: SIMD2<Float>) -> SIMD3<Float> {
        let x = min(Float(width - 1), max(0, uv.x * Float(width) - 0.5))
        let y = min(Float(height - 1), max(0, uv.y * Float(height) - 0.5))
        let x0 = Int(x), x1 = min(x0 + 1, width - 1)
        let y0 = Int(y), y1 = min(y0 + 1, height - 1)
        let u = x - Float(x0), v = y - Float(y0)
        let top = SIMD3<Float>(pixels[y0 * width + x0]) * (1 - u) + SIMD3<Float>(pixels[y0 * width + x1]) * u
        let bottom = SIMD3<Float>(pixels[y1 * width + x0]) * (1 - u) + SIMD3<Float>(pixels[y1 * width + x1]) * u
        let pixel = top * (1 - v) + bottom * v
        let luma = fullRange ? pixel.x : (pixel.x - 16) * (255 / 219)
        let scale: Float = fullRange ? 1 : 255 / 224
        let cb = (pixel.y - 128) * scale
        let cr = (pixel.z - 128) * scale
        let rgb = SIMD3(luma + 1.402 * cr, luma - 0.344136 * cb - 0.714136 * cr, luma + 1.772 * cb)
        return simd_clamp(rgb / 255, SIMD3(repeating: 0), SIMD3(repeating: 1))
    }
}

struct ScanColors: Sendable {
    private struct Sample: Sendable {
        var color: SIMD3<Float>
        var quality: Float
    }

    private var samples: [SIMD3<Int32>: Sample] = [:]
    private(set) var frames: [ColorFrame] = []

    mutating func record(_ frame: ColorFrame) {
        let nearest = frames.indices.min {
            distance(frames[$0], frame) < distance(frames[$1], frame)
        }
        if let nearest, distance(frames[nearest], frame) < 0.12 {
            frames[nearest] = frame
        } else if frames.count < 36 {
            frames.append(frame)
        } else if let nearest {
            // Prefer replacing a view that is already covered by another keyframe.
            let redundant = frames.indices.map { index in
                frames.indices.filter { $0 != index }.map { distance(frames[index], frames[$0]) }.min() ?? 0
            }
            if let index = redundant.indices.min(by: { redundant[$0] < redundant[$1] }),
               redundant[index] < distance(frames[nearest], frame) {
                frames[index] = frame
            }
        }
    }

    mutating func paint(_ mesh: inout ScanMesh, at center: SIMD3<Float>, with frame: ColorFrame?) {
        for index in mesh.triangles.indices {
            let face = mesh.triangles[index]
            let point = center + face.center
            let bucket = SIMD3<Int32>((face.center / 0.015).rounded(.down))
            if let frame, let projected = frame.project(point) {
                let angle = abs(simd_dot(face.normal, simd_normalize(frame.position - point)))
                let quality = angle / max(projected.depth, 0.2)
                let color = frame.color(at: projected.uv)
                if quality > 0.08, quality >= (samples[bucket]?.quality ?? 0) * 0.8 {
                    let blended = samples[bucket].map { $0.color * 0.65 + color * 0.35 } ?? color
                    samples[bucket] = Sample(color: blended, quality: quality)
                }
            }
            mesh.triangles[index].color = samples[bucket]?.color
        }
    }

    private func distance(_ a: ColorFrame, _ b: ColorFrame) -> Float {
        simd_distance(a.position, b.position) + max(0, 1 - simd_dot(a.direction, b.direction)) * 0.8
    }
}
