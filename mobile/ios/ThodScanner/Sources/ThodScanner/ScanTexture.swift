import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers
import simd

struct ScanTexture: Sendable {
    static let neutral = SIMD3<Float>(0.48, 0.52, 0.58)
    let jpeg: Data
    let columns: Int
    let rows: Int
    let tile: Int
    private let inset: Float

    init?(mesh: ScanMesh, refined: ScanMesh, center: SIMD3<Float>, frames: [ColorFrame], pixels: Int) {
        guard !mesh.triangles.isEmpty, !frames.isEmpty else { return nil }
        let columns = Int(ceil(sqrt(Double(mesh.triangles.count))))
        let rows = (mesh.triangles.count + columns - 1) / columns
        let tile = min(160, pixels / max(columns, rows))
        guard tile >= 2 else { return nil }
        let inset: Float = tile >= 12 ? 2 : tile >= 5 ? 1 : 0
        let inner = Float(tile - 1) - 2 * inset
        guard inner > 0 else { return nil }
        let width = columns * tile
        let height = rows * tile
        let charts = TextureSurfaces(baseCount: mesh.triangles.count, refined: refined)
        var rgba = Data(repeating: 255, count: width * height * 4)
        let anyColor = rgba.withUnsafeMutableBytes { raw in
            let pixels = raw.bindMemory(to: UInt8.self)
            var anyColor = false
            for (index, face) in mesh.triangles.enumerated() {
                if index % 32 == 0 && Task.isCancelled { return false }
                let location = center + face.center
                let candidates = frames.compactMap { frame -> (frame: ColorFrame, quality: Float)? in
                    guard let sample = frame.project(location) else { return nil }
                    let ray = frame.position - location
                    let angle = abs(simd_dot(face.normal, simd_normalize(ray)))
                    guard angle >= 0.17 else { return nil }
                    let quality = angle * angle * frame.textureQuality(at: sample.uv) / max(sample.depth * sample.depth, 0.04)
                    return (frame, quality)
                }.sorted { $0.quality > $1.quality }.prefix(3)

                anyColor = anyColor || !candidates.isEmpty || face.color != nil
                let tileX = index % columns * tile
                let tileY = index / columns * tile
                let start = center + face.a
                let ab = face.b - face.a
                let ac = face.c - face.a
                let fallback = face.color ?? Self.neutral
                let texels = charts.positions(for: index, tile: tile, inset: inset, inner: inner)
                for y in 0..<tile {
                    for x in 0..<tile {
                        let u = max(0, (Float(x) - inset) / inner)
                        let v = max(0, (Float(y) - inset) / inner)
                        let scale = max(1, u + v)
                        let chartX = Int((inset + u / scale * inner).rounded())
                        let chartY = Int((inset + v / scale * inner).rounded())
                        let surface = texels?[chartY * tile + chartX].map { center + $0 }
                            ?? start + ab * (u / scale) + ac * (v / scale)
                        var reference: SIMD3<Float>?
                        var weighted = SIMD3<Float>.zero
                        var weight: Float = 0
                        for (frame, score) in candidates {
                            // Check visibility at each texel, including the borders of the chart.
                            guard let projected = frame.project(surface) else { continue }
                            let rgb = frame.color(at: projected.uv)
                            if let reference, simd_distance_squared(rgb, reference) > 0.16 { continue }
                            if reference == nil { reference = rgb }
                            weighted += rgb * score
                            weight += score
                        }
                        let color = weight > 0 ? weighted / weight : fallback
                        let offset = ((tileY + y) * width + tileX + x) * 4
                        pixels[offset] = UInt8(clamping: Int(color.x * 255))
                        pixels[offset + 1] = UInt8(clamping: Int(color.y * 255))
                        pixels[offset + 2] = UInt8(clamping: Int(color.z * 255))
                    }
                }
            }
            return anyColor
        }
        guard anyColor, !Task.isCancelled,
              let provider = CGDataProvider(data: rgba as CFData),
              let space = CGColorSpace(name: CGColorSpace.sRGB),
              let image = CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
                                  bytesPerRow: width * 4, space: space,
                                  bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                                  provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
        else { return nil }
        let compressed = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(compressed, UTType.jpeg.identifier as CFString, 1, nil)
        else { return nil }
        CGImageDestinationAddImage(destination, image, [kCGImageDestinationLossyCompressionQuality: 0.96] as CFDictionary)
        guard CGImageDestinationFinalize(destination) else { return nil }
        jpeg = compressed as Data
        self.columns = columns
        self.rows = rows
        self.tile = tile
        self.inset = inset
    }

    func coordinates(for patch: TexturePatch) -> [SIMD2<Float>] {
        let origin = SIMD2(Float(patch.index % columns * tile), Float(patch.index / columns * tile))
        let size = SIMD2(Float(columns * tile), Float(rows * tile))
        let inner = Float(tile - 1) - 2 * inset
        return [patch.a, patch.b, patch.c].map { (origin + SIMD2(repeating: inset + 0.5) + $0 * inner) / size }
    }
}

private struct TextureSurfaces {
    let triangles: [ScanMesh.Face]
    let first: [Int]
    let next: [Int]

    init(baseCount: Int, refined: ScanMesh) {
        triangles = refined.triangles
        var first = Array(repeating: -1, count: baseCount)
        var next: [Int] = []
        next.reserveCapacity(triangles.count)
        for (index, face) in triangles.enumerated() {
            if let patch = face.patch, first.indices.contains(patch.index) {
                next.append(first[patch.index])
                first[patch.index] = index
            } else {
                next.append(-1)
            }
        }
        self.first = first
        self.next = next
    }

    func positions(for chart: Int, tile: Int, inset: Float, inner: Float) -> [SIMD3<Float>?]? {
        var current = first[chart]
        guard current >= 0 else { return nil }
        var positions = Array<SIMD3<Float>?>(repeating: nil, count: tile * tile)
        func inTile(_ uv: SIMD2<Float>) -> SIMD2<Float> { SIMD2(repeating: inset) + uv * inner }
        func cross(_ a: SIMD2<Float>, _ b: SIMD2<Float>) -> Float { a.x * b.y - a.y * b.x }
        while current >= 0 {
            let triangle = triangles[current]
            current = next[current]
            guard let patch = triangle.patch else { continue }
            let a = inTile(patch.a), b = inTile(patch.b), c = inTile(patch.c)
            let ab = b - a, ac = c - a
            let denominator = cross(ab, ac)
            guard abs(denominator) > 1e-10 else { continue }
            let low = simd_min(a, simd_min(b, c)), high = simd_max(a, simd_max(b, c))
            let x0 = max(0, Int(ceil(low.x - 0.001))), x1 = min(tile - 1, Int(floor(high.x + 0.001)))
            let y0 = max(0, Int(ceil(low.y - 0.001))), y1 = min(tile - 1, Int(floor(high.y + 0.001)))
            guard x0 <= x1, y0 <= y1 else { continue }
            for y in y0...y1 {
                for x in x0...x1 {
                    let point = SIMD2(Float(x), Float(y)) - a
                    let u = cross(point, ac) / denominator
                    let v = cross(ab, point) / denominator
                    if u >= -0.001, v >= -0.001, u + v <= 1.001 {
                        positions[y * tile + x] = triangle.a + (triangle.b - triangle.a) * u
                            + (triangle.c - triangle.a) * v
                    }
                }
            }
        }
        return positions
    }
}
