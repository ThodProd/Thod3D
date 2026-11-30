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

    static func save(_ mesh: ScanMesh, texture: ScanTexture?, name: String) throws -> URL {
        let forbidden = CharacterSet(charactersIn: "/\\:").union(.controlCharacters)
        let safe = name.components(separatedBy: forbidden).joined(separator: "_")
            .trimmingCharacters(in: .whitespacesAndNewlines.union(CharacterSet(charactersIn: ".")))
        guard !safe.isEmpty else { throw CocoaError(.fileWriteInvalidFileName) }
        let stem = String(safe.prefix(64))
        let data = try encode(mesh, texture: texture)
        let folder = folder()
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let staged = folder.appendingPathComponent(".\(UUID().uuidString).tmp")
        defer { try? FileManager.default.removeItem(at: staged) }
        try data.write(to: staged)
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

    static func encode(_ mesh: ScanMesh, texture: ScanTexture?) throws -> Data {
        guard !mesh.triangles.isEmpty else { throw CocoaError(.fileWriteUnknown) }
        let count = mesh.triangles.count * 3
        let stride = texture == nil ? 24 : 32
        var buffer = Data()
        buffer.reserveCapacity(count * stride + (texture?.jpeg.count ?? 0))
        var lo = mesh.triangles[0].a
        var hi = lo
        for (index, face) in mesh.triangles.enumerated() {
            let uv = texture?.coordinates(for: face.patch ?? TexturePatch(index: index))
            for (corner, point) in [face.a, face.b, face.c].enumerated() {
                lo = simd_min(lo, point)
                hi = simd_max(hi, point)
                for value in [point.x, point.y, point.z, face.normal.x, face.normal.y, face.normal.z] {
                    buffer.little(value.bitPattern)
                }
                if let uv {
                    buffer.little(uv[corner].x.bitPattern)
                    buffer.little(uv[corner].y.bitPattern)
                }
            }
        }
        let vertexBytes = buffer.count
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
        if let texture {
            views.append(["buffer": 0, "byteOffset": vertexBytes, "byteLength": texture.jpeg.count])
            accessors.append(["bufferView": 0, "byteOffset": 24, "componentType": 5126, "count": count, "type": "VEC2"])
            attributes["TEXCOORD_0"] = 2
            material.removeValue(forKey: "baseColorFactor")
            material["baseColorTexture"] = ["index": 0]
            gltf["images"] = [["bufferView": 1, "mimeType": "image/jpeg"]]
            gltf["samplers"] = [["magFilter": 9729, "minFilter": 9729, "wrapS": 33071, "wrapT": 33071]]
            gltf["textures"] = [["source": 0, "sampler": 0]]
            buffer.append(texture.jpeg)
        }
        gltf["meshes"] = [["primitives": [["attributes": attributes, "material": 0]]]]
        gltf["materials"] = [["pbrMetallicRoughness": material, "doubleSided": true]]
        gltf["bufferViews"] = views
        gltf["accessors"] = accessors
        gltf["buffers"] = [["byteLength": buffer.count]]
        var json = try JSONSerialization.data(withJSONObject: gltf, options: .sortedKeys)
        while json.count % 4 != 0 { json.append(0x20) }
        while buffer.count % 4 != 0 { buffer.append(0) }
        let totalSize = 28 + json.count + buffer.count
        guard totalSize <= Int(UInt32.max) else { throw CocoaError(.fileWriteUnknown) }
        var file = Data()
        file.reserveCapacity(totalSize)
        file.little(UInt32(0x46546C67))
        file.little(UInt32(2))
        file.little(UInt32(totalSize))
        file.little(UInt32(json.count))
        file.little(UInt32(0x4E4F534A))
        file.append(json)
        file.little(UInt32(buffer.count))
        file.little(UInt32(0x004E4942))
        file.append(buffer)
        return file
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
              let view = json["bufferViews"] as? [[String: Int]], (1...2).contains(view.count),
              let accessor = json["accessors"] as? [[String: Any]],
              let count = accessor.first?["count"] as? Int, count >= 3, count <= size / 24, count % 3 == 0,
              let stride = view[0]["byteStride"], stride == (view.count == 2 ? 32 : 24) else { throw error }
        let start = binary + 8
        let end = start + count * stride
        guard end <= data.count, view[0]["byteLength"] == count * stride else { throw error }
        var result = PreviewData(vertices: data.subdata(in: start..<end), count: count, stride: stride)
        if view.count == 2 {
            guard end < data.count, view[1]["byteOffset"] == count * stride,
                  let length = view[1]["byteLength"], (1...data.count - end).contains(length) else { throw error }
            result.jpeg = data.subdata(in: end..<(end + length))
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
