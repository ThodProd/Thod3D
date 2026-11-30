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
    static let tile = 8

    init?(mesh: ScanMesh, center: SIMD3<Float>, frames: [ColorFrame]) {
        guard !mesh.triangles.isEmpty, !frames.isEmpty else { return nil }
        let columns = Int(ceil(sqrt(Double(mesh.triangles.count))))
        let rows = (mesh.triangles.count + columns - 1) / columns
        let width = columns * Self.tile
        let height = rows * Self.tile
        var rgba = Data(repeating: 255, count: width * height * 4)
        let anyColor = rgba.withUnsafeMutableBytes { raw in
            let pixels = raw.bindMemory(to: UInt8.self)
            var anyColor = false
            for (index, face) in mesh.triangles.enumerated() {
                if index % 256 == 0 && Task.isCancelled { return false }
                let location = center + face.center
                var best: ColorFrame?
                var bestQuality: Float = 0
                for frame in frames {
                    guard let sample = frame.project(location) else { continue }
                    let angle = abs(simd_dot(face.normal, simd_normalize(frame.position - location)))
                    let quality = angle / max(sample.depth, 0.2)
                    if quality > bestQuality {
                        bestQuality = quality
                        best = frame
                    }
                }
                anyColor = anyColor || best != nil || face.color != nil
                let tileX = index % columns * Self.tile
                let tileY = index / columns * Self.tile
                for y in 0..<Self.tile {
                    for x in 0..<Self.tile {
                        let u = max(0, (Float(x) - 1) / 5)
                        let v = max(0, (Float(y) - 1) / 5)
                        let scale = max(1, u + v)
                        let surface = center + face.a + (face.b - face.a) * (u / scale) + (face.c - face.a) * (v / scale)
                        let color: SIMD3<Float>
                        if let best, let projected = best.project(surface, checkDepth: false) {
                            color = best.color(at: projected.uv)
                        } else {
                            color = face.color ?? Self.neutral
                        }
                        let offset = ((tileY + y) * width + tileX + x) * 4
                        pixels[offset] = UInt8(color.x * 255)
                        pixels[offset + 1] = UInt8(color.y * 255)
                        pixels[offset + 2] = UInt8(color.z * 255)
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
        let textureBudget = ModelFile.transferLimit - mesh.triangles.count * 96 - 64 * 1024
        var result: Data?
        for quality in [0.91, 0.76, 0.60] {
            guard !Task.isCancelled else { return nil }
            let compressed = NSMutableData()
            guard let destination = CGImageDestinationCreateWithData(compressed, UTType.jpeg.identifier as CFString, 1, nil)
            else { return nil }
            CGImageDestinationAddImage(destination, image, [kCGImageDestinationLossyCompressionQuality: quality] as CFDictionary)
            if CGImageDestinationFinalize(destination), compressed.length <= textureBudget {
                result = compressed as Data
                break
            }
        }
        guard let result else { return nil }
        jpeg = result
        self.columns = columns
        self.rows = rows
    }

    func coordinates(_ index: Int) -> [SIMD2<Float>] {
        let x = Float(index % columns * Self.tile)
        let y = Float(index / columns * Self.tile)
        let size = SIMD2(Float(columns * Self.tile), Float(rows * Self.tile))
        return [SIMD2(x + 1.5, y + 1.5), SIMD2(x + 6.5, y + 1.5), SIMD2(x + 1.5, y + 6.5)].map { $0 / size }
    }
}
