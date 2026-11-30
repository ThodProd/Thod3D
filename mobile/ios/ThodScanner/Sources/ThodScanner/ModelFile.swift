import Foundation
import SceneKit
import simd

enum ModelFile {
    static let transferLimit = 256 * 1024 * 1024
    static let formats = ["glb", "stl", "obj", "ply"]

    static func documents() -> URL {
        FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
    }

    static func folder() -> URL { documents().appendingPathComponent("Модели", isDirectory: true) }

    static func list() -> [URL] {
        let manager = FileManager.default
        func files(in folder: URL, extensions: [String]) -> [URL] {
            ((try? manager.contentsOfDirectory(at: folder, includingPropertiesForKeys: [.contentModificationDateKey],
                                               options: [.skipsHiddenFiles])) ?? []).filter {
                extensions.contains($0.pathExtension.lowercased())
            }
        }
        return (files(in: folder(), extensions: ["glb"]) + files(in: documents(), extensions: ["stl"]))
            .sorted {
                let a = (try? $0.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
                let b = (try? $1.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
                return a == b ? $0.lastPathComponent < $1.lastPathComponent : a > b
            }
    }

    static func save(_ mesh: ScanMesh, preview: ScanMesh, texture: ScanTexture?, name: String) throws -> URL {
        let forbidden = CharacterSet(charactersIn: "/\\:").union(.controlCharacters)
        let safe = name.components(separatedBy: forbidden).joined(separator: "_")
            .trimmingCharacters(in: .whitespacesAndNewlines.union(CharacterSet(charactersIn: ".")))
        guard !safe.isEmpty else { throw CocoaError(.fileWriteInvalidFileName) }
        let stem = String(safe.prefix(64))
        let folder = folder()
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let staged = folder.appendingPathComponent(".\(UUID().uuidString).tmp")
        defer { try? FileManager.default.removeItem(at: staged) }
        try write(mesh, preview: preview, texture: texture, to: staged)
        var index = 1
        while true {
            let suffix = index == 1 ? "" : " (\(index))"
            let url = folder.appendingPathComponent(stem + suffix).appendingPathExtension("glb")
            do {
                try FileManager.default.moveItem(at: staged, to: url)
                return url
            } catch let error as CocoaError where error.code == .fileWriteFileExists {
                index += 1
            }
        }
    }

    private static func write(_ mesh: ScanMesh, preview: ScanMesh, texture: ScanTexture?, to url: URL) throws {
        guard let first = mesh.triangles.first else { throw CocoaError(.fileWriteUnknown) }
        let count = mesh.triangles.count * 3
        let stride = texture == nil ? 24 : 32
        let vertexBytes = count * stride
        var lo = first.a
        var hi = lo
        for face in mesh.triangles {
            lo = simd_min(lo, simd_min(face.a, simd_min(face.b, face.c)))
            hi = simd_max(hi, simd_max(face.a, simd_max(face.b, face.c)))
        }
        var views: [[String: Any]] = [
            ["buffer": 0, "byteOffset": 0, "byteLength": vertexBytes, "byteStride": stride, "target": 34962]
        ]
        var accessors: [[String: Any]] = [
            ["bufferView": 0, "byteOffset": 0, "componentType": 5126, "count": count, "type": "VEC3",
             "min": [lo.x, lo.y, lo.z], "max": [hi.x, hi.y, hi.z]],
            ["bufferView": 0, "byteOffset": 12, "componentType": 5126, "count": count, "type": "VEC3"]
        ]
        var attributes = ["POSITION": 0, "NORMAL": 1]
        var material: [String: Any] = [
            "metallicFactor": 0, "roughnessFactor": 1,
            "baseColorFactor": [0.48, 0.52, 0.58, 1]
        ]
        var gltf: [String: Any] = [
            "asset": ["version": "2.0", "generator": "ThodScanner"],
            "scene": 0, "scenes": [["nodes": [0]]], "nodes": [["mesh": 0]]
        ]
        var binarySize = vertexBytes
        if let texture {
            views.append(["buffer": 0, "byteOffset": vertexBytes, "byteLength": texture.jpeg.count])
            accessors.append(["bufferView": 0, "byteOffset": 24, "componentType": 5126, "count": count, "type": "VEC2"])
            attributes["TEXCOORD_0"] = 2
            material.removeValue(forKey: "baseColorFactor")
            material["baseColorTexture"] = ["index": 0]
            gltf["images"] = [["bufferView": 1, "mimeType": "image/jpeg"]]
            gltf["samplers"] = [["magFilter": 9729, "minFilter": 9729, "wrapS": 33071, "wrapT": 33071]]
            gltf["textures"] = [["source": 0, "sampler": 0]]
            binarySize += texture.jpeg.count
        }
        let previewCount = preview.triangles.count * 3
        let hasPreview = previewCount > 0 && previewCount < count
        let previewPadding = hasPreview ? (4 - binarySize % 4) % 4 : 0
        if hasPreview {
            let previewBytes = previewCount * stride
            gltf["extras"] = ["thodPreviewView": views.count, "thodPreviewCount": previewCount]
            views.append(["buffer": 0, "byteOffset": binarySize + previewPadding, "byteLength": previewBytes,
                          "byteStride": stride])
            binarySize += previewPadding + previewBytes
        }
        gltf["meshes"] = [["primitives": [["attributes": attributes, "material": 0]]]]
        gltf["materials"] = [["pbrMetallicRoughness": material, "doubleSided": true]]
        gltf["bufferViews"] = views
        gltf["accessors"] = accessors
        gltf["buffers"] = [["byteLength": binarySize]]
        var json = try JSONSerialization.data(withJSONObject: gltf, options: .sortedKeys)
        while json.count % 4 != 0 { json.append(0x20) }
        let padding = (4 - binarySize % 4) % 4
        let totalSize = 28 + json.count + binarySize + padding
        guard totalSize <= Int(UInt32.max) else { throw CocoaError(.fileWriteUnknown) }
        try Data().write(to: url, options: .withoutOverwriting)
        let output = try FileHandle(forWritingTo: url)
        defer { try? output.close() }
        var header = Data()
        header.little(UInt32(0x46546C67))
        header.little(UInt32(2))
        header.little(UInt32(totalSize))
        header.little(UInt32(json.count))
        header.little(UInt32(0x4E4F534A))
        header.append(json)
        header.little(UInt32(binarySize + padding))
        header.little(UInt32(0x004E4942))
        try output.write(contentsOf: header)
        try writeVertices(mesh, texture: texture, to: output)
        if let texture { try output.write(contentsOf: texture.jpeg) }
        if hasPreview {
            try output.write(contentsOf: Data(count: previewPadding))
            try writeVertices(preview, texture: texture, to: output)
        }
        try output.write(contentsOf: Data(count: padding))
        try output.synchronize()
    }

    private static func writeVertices(_ mesh: ScanMesh, texture: ScanTexture?, to output: FileHandle) throws {
        var buffer = Data()
        buffer.reserveCapacity(256 * 1024 + 96)
        for (index, face) in mesh.triangles.enumerated() {
            let uv = texture?.coordinates(for: face.patch ?? TexturePatch(index: index))
            for (corner, point) in [face.a, face.b, face.c].enumerated() {
                for value in [point.x, point.y, point.z, face.normal.x, face.normal.y, face.normal.z] {
                    buffer.little(value.bitPattern)
                }
                if let uv {
                    buffer.little(uv[corner].x.bitPattern)
                    buffer.little(uv[corner].y.bitPattern)
                }
            }
            if buffer.count >= 256 * 1024 {
                try output.write(contentsOf: buffer)
                buffer.removeAll(keepingCapacity: true)
            }
        }
        if !buffer.isEmpty { try output.write(contentsOf: buffer) }
    }

    struct PreviewData: Sendable {
        var mesh: ScanMesh?
        var vertices: Data = Data()
        var count = 0
        var stride = 0
        var jpeg: Data?

        @MainActor
        func scene() -> SCNScene {
            if let mesh { return ScanMesh.preview(mesh.geometry()) }
            func source(_ semantic: SCNGeometrySource.Semantic, _ components: Int, _ offset: Int) -> SCNGeometrySource {
                SCNGeometrySource(data: vertices, semantic: semantic, vectorCount: count,
                                  usesFloatComponents: true, componentsPerVector: components, bytesPerComponent: 4,
                                  dataOffset: offset, dataStride: stride)
            }
            var sources = [source(.vertex, 3, 0), source(.normal, 3, 12)]
            if jpeg != nil { sources.append(source(.texcoord, 2, 24)) }
            let geometry = ScanMesh.geometry(sources: sources, vertexCount: count, jpeg: jpeg)
            if jpeg == nil { geometry.firstMaterial?.diffuse.contents = UIColor.systemGray }
            return ScanMesh.preview(geometry)
        }
    }

    static func readPreview(_ url: URL) throws -> PreviewData {
        let error = CocoaError(.fileReadCorruptFile)
        let size = try url.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0
        guard size > 0, size <= Int(UInt32.max) else { throw error }
        let data = try Data(contentsOf: url, options: .mappedIfSafe)
        if url.pathExtension.lowercased() == "stl" {
            guard data.count >= 84 else { throw error }
            let count = data.word(80)
            guard (1...180_000).contains(count), data.count == 84 + count * 50 else { throw error }
            var mesh = ScanMesh()
            mesh.triangles.reserveCapacity(count)
            for index in 0..<count {
                let start = 84 + index * 50 + 12
                func corner(_ offset: Int) -> SIMD3<Float> {
                    let x = Float(bitPattern: UInt32(data.word(start + offset)))
                    let y = Float(bitPattern: UInt32(data.word(start + offset + 4)))
                    let z = Float(bitPattern: UInt32(data.word(start + offset + 8)))
                    return SIMD3(x, z, -y) / 1000
                }
                if let face = ScanMesh.Face(corner(0), corner(12), corner(24)) { mesh.triangles.append(face) }
            }
            guard !mesh.triangles.isEmpty else { throw error }
            return PreviewData(mesh: mesh)
        }

        guard data.count >= 28, data.word(0) == 0x46546C67, data.word(4) == 2, data.word(8) == data.count,
              data.word(16) == 0x4E4F534A else { throw error }
        let binary = 20 + data.word(12)
        guard binary <= data.count - 8, data.word(binary + 4) == 0x004E4942,
              binary + 8 + data.word(binary) == data.count,
              let json = try JSONSerialization.jsonObject(with: data[20..<binary]) as? [String: Any],
              let asset = json["asset"] as? [String: String], asset["generator"] == "ThodScanner",
              let views = json["bufferViews"] as? [[String: Int]], (1...3).contains(views.count),
              let accessor = json["accessors"] as? [[String: Any]],
              let count = accessor.first?["count"] as? Int, count >= 3, count <= size / 24, count % 3 == 0,
              let stride = views[0]["byteStride"], stride == 24 || stride == 32 else { throw error }
        let start = binary + 8
        func part(_ index: Int) throws -> Range<Int> {
            guard views.indices.contains(index), let offset = views[index]["byteOffset"],
                  let length = views[index]["byteLength"], offset >= 0, length > 0,
                  offset <= data.count - start, length <= data.count - start - offset else { throw error }
            return start + offset..<start + offset + length
        }
        var vertices = try part(0)
        guard vertices.count == count * stride else { throw error }
        var previewCount = count
        if let extras = json["extras"] as? [String: Int],
           let view = extras["thodPreviewView"], view != 0,
           let lightweightCount = extras["thodPreviewCount"],
           lightweightCount >= 3, lightweightCount <= count, lightweightCount % 3 == 0 {
            let preview = try part(view)
            guard preview.count == lightweightCount * stride else { throw error }
            vertices = preview
            previewCount = lightweightCount
        }
        var result = PreviewData(vertices: data.subdata(in: vertices), count: previewCount, stride: stride)
        if stride == 32 {
            guard let images = json["images"] as? [[String: Any]],
                  let imageView = images.first?["bufferView"] as? Int, imageView != 0 else { throw error }
            result.jpeg = data.subdata(in: try part(imageView))
        }
        return result
    }
}

private extension Data {
    mutating func little(_ value: UInt32) {
        var ordered = value.littleEndian
        Swift.withUnsafeBytes(of: &ordered) { append(contentsOf: $0) }
    }

    func word(_ offset: Int) -> Int {
        withUnsafeBytes { Int(UInt32(littleEndian: $0.loadUnaligned(fromByteOffset: offset, as: UInt32.self))) }
    }
}
