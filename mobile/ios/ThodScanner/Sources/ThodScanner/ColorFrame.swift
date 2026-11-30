import ARKit

struct ColorFrame: Sendable {
    struct Projection {
        let uv: SIMD2<Float>
        let depth: Float
    }

    let position: SIMD3<Float>
    let direction: SIMD3<Float>
    private let view: simd_float4x4
    private let cameraToWorld: simd_float4x4
    private let right: SIMD3<Float>
    private let focal: SIMD2<Float>
    private let principal: SIMD2<Float>
    private let width: Int
    private let height: Int
    private let pixels: [SIMD3<UInt8>]
    private let fullRange: Bool
    private let depthWidth: Int
    private let depthHeight: Int
    private var depths: [Float]
    private var depthWeights: [UInt8] = []

    init?(_ frame: ARFrame, colorWidth: Int) {
        let camera = frame.camera
        let image = frame.capturedImage
        guard let depth = frame.sceneDepth?.depthMap,
              CVPixelBufferGetPlaneCount(image) == 2,
              [kCVPixelFormatType_DepthFloat32, kCVPixelFormatType_OneComponent32Float]
                  .contains(CVPixelBufferGetPixelFormatType(depth)),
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

        // Intrinsics and pixel buffers use native sensor axes. The world pose comes from the same AR frame.
        let transform = camera.transform
        cameraToWorld = transform
        right = SIMD3(transform.columns.0.x, transform.columns.0.y, transform.columns.0.z)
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

    func poseDistance(to frame: ColorFrame) -> Float {
        simd_distance(position, frame.position)
            + max(0, 1 - simd_dot(direction, frame.direction)) * 0.8
            + max(0, 1 - simd_dot(right, frame.right)) * 0.12
    }

    func sameView(as frame: ColorFrame) -> Bool {
        simd_distance_squared(position, frame.position) < 0.035 * 0.035
            && simd_dot(direction, frame.direction) > 0.9976
            && simd_dot(right, frame.right) > 0.9976
    }

    mutating func combineDepth(with next: ColorFrame, center: SIMD3<Float>, radius: Float) -> Bool {
        if depthWeights.isEmpty { depthWeights = Array(repeating: 1, count: depths.count) }
        let dims = SIMD2(Float(depthWidth), Float(depthHeight))
        let radiusSquared = radius * radius
        var merged = 0
        for y in 0..<depthHeight {
            for x in 0..<depthWidth {
                let index = y * depthWidth + x
                let depth = depths[index]
                guard depth.isFinite, depth > 0.15, depth < 2.5 else { continue }
                let uv = (SIMD2(Float(x), Float(y)) + 0.5) / dims
                let world = worldPoint(uv, depth)
                guard simd_distance_squared(world, center) <= radiusSquared,
                      let mapped = next.project(world, checkDepth: false),
                      let measured = next.stableDepth(at: mapped),
                      abs(measured - mapped.depth) <= max(0.018, mapped.depth * 0.025) else { continue }

                // Reproject the measured point into the reference camera before averaging depth.
                let sample = next.worldPoint(mapped.uv, measured)
                let incoming = simd_dot(sample - position, direction)
                guard incoming.isFinite, incoming > 0.15 else { continue }
                let weight = depthWeights[index]
                depths[index] = depth + (incoming - depth) / Float(weight + 1)
                depthWeights[index] = min(weight + 1, 12)
                merged += 1
            }
        }
        return merged >= 8
    }

    private func worldPoint(_ uv: SIMD2<Float>, _ depth: Float) -> SIMD3<Float> {
        let xy = (uv - principal) / focal * depth
        let world = cameraToWorld * SIMD4(xy.x, -xy.y, -depth, 1)
        return SIMD3(world.x, world.y, world.z)
    }

    private func stableDepth(at projection: Projection) -> Float? {
        guard depthWidth >= 2, depthHeight >= 2 else { return nil }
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
        return (a + (b - a) * u) * (1 - v) + (c + (d - c) * u) * v
    }

    func surfaceOffset(at point: SIMD3<Float>, normal: SIMD3<Float>) -> (offset: Float, weight: Float)? {
        guard let projection = project(point, checkDepth: false) else { return nil }
        let ray = point - position
        let incidence = abs(simd_dot(normal, simd_normalize(ray)))
        guard incidence >= 0.35, let depth = stableDepth(at: projection) else { return nil }
        let offset = (depth - projection.depth) * simd_dot(ray, normal) / projection.depth
        let weight = incidence * incidence / max(0.1, projection.depth * projection.depth)
        return (offset, weight)
    }

    func textureQuality(at uv: SIMD2<Float>) -> Float {
        let x = min(width - 1, max(0, Int(uv.x * Float(width))))
        let y = min(height - 1, max(0, Int(uv.y * Float(height))))
        let luma = Float(pixels[y * width + x].x)
        let left = Float(pixels[y * width + max(0, x - 2)].x)
        let right = Float(pixels[y * width + min(width - 1, x + 2)].x)
        let top = Float(pixels[max(0, y - 2) * width + x].x)
        let bottom = Float(pixels[min(height - 1, y + 2) * width + x].x)
        let localDetail = min(1, (abs(left - right) + abs(top - bottom)) / 90)
        let exposure = min(1, min(luma, 255 - luma) / 24)
        return (0.88 + localDetail * 0.25) * (0.60 + exposure * 0.40)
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

    struct Revisit {
        let count: Int
    }

    private struct Exposure: Sendable {
        let station: Int
        let frame: ColorFrame
    }

    private var samples: [SIMD3<Int32>: Sample] = [:]
    private(set) var frames: [ColorFrame] = []
    private var visits: [Int] = []
    private var exposures: [Exposure] = []
    private var recent: [Int] = []

    var textureFrames: [ColorFrame] { frames + exposures.map(\.frame) }
    var previewDepth: [ColorFrame] { recent.map { frames[$0] } }

    mutating func record(_ frame: ColorFrame, center: SIMD3<Float>, radius: Float) -> Revisit? {
        let nearest = frames.indices.min {
            frames[$0].poseDistance(to: frame) < frames[$1].poseDistance(to: frame)
        }
        if let nearest, frames[nearest].sameView(as: frame),
           frames[nearest].combineDepth(with: frame, center: center, radius: radius) {
            visits[nearest] = min(999, visits[nearest] + 1)
            keepExposure(frame, at: nearest)
            recent.removeAll { $0 == nearest }
            recent.append(nearest)
            if recent.count > 3 { recent.removeFirst() }
            return Revisit(count: visits[nearest])
        }
        if let nearest, frames[nearest].poseDistance(to: frame) < 0.05, visits[nearest] == 1 {
            frames[nearest] = frame
        } else if frames.count < 32 {
            frames.append(frame)
            visits.append(1)
        } else if let nearest {
            // Replace a redundant view while preserving repeat observations where possible.
            let redundant = frames.indices.map { index in
                frames.indices.filter { $0 != index }.map { frames[index].poseDistance(to: frames[$0]) }.min() ?? 0
            }
            if let index = redundant.indices.min(by: {
                redundancy(redundant[$0], visits[$0]) < redundancy(redundant[$1], visits[$1])
            }), redundancy(redundant[index], visits[index]) < frames[nearest].poseDistance(to: frame) {
                exposures.removeAll { $0.station == index }
                recent.removeAll { $0 == index }
                frames[index] = frame
                visits[index] = 1
            }
        }
        return nil
    }

    private mutating func keepExposure(_ frame: ColorFrame, at station: Int) {
        let matches = exposures.indices.filter { exposures[$0].station == station }
        if matches.count >= 2, let oldest = matches.first {
            exposures.remove(at: oldest)
        } else if exposures.count >= 14 {
            exposures.removeFirst()
        }
        exposures.append(Exposure(station: station, frame: frame))
    }

    private func redundancy(_ distance: Float, _ visits: Int) -> Float {
        distance * (visits > 1 ? 2 : 1)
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
}
