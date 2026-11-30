import Darwin
import simd

struct ScanQuality: Sendable, Equatable {
    var targetFaces = 350_000
    var edgeMM: Double = 4
    var texturePixels = 4096
    var removeBackground = true
    var fillToTarget = false
    var optimizePlanes = false

    // Reserve headroom for the live RGB/depth frames, atlas and SceneKit.
    var availableFaces: Int {
        let available = Int(os_proc_available_memory())
        let estimated = available > 0 ? max(50_000, (available - 176 * 1024 * 1024) / 850) : 180_000
        return min(max(1, targetFaces), estimated)
    }
}

struct RefinedScan: Sendable {
    let mesh: ScanMesh
    let preview: ScanMesh
}

struct TexturePatch: Sendable {
    let index: Int
    var a: SIMD2<Float> = SIMD2(0, 0)
    var b: SIMD2<Float> = SIMD2(1, 0)
    var c: SIMD2<Float> = SIMD2(0, 1)
}

extension ScanMesh {
    func alignedToDepth(center: SIMD3<Float>, frames: [ColorFrame], maximum: Float) -> ScanMesh {
        guard !frames.isEmpty else { return self }
        var vertices: [SIMD3<Int32>: (point: SIMD3<Float>, normals: SIMD3<Float>, uses: Int)] = [:]
        for (index, face) in triangles.enumerated() {
            if index % 1024 == 0 && Task.isCancelled { return self }
            for point in [face.a, face.b, face.c] {
                let key = vertexKey(point)
                var vertex = vertices[key] ?? (point, SIMD3<Float>.zero, 0)
                vertex.normals += face.normal
                vertex.uses += 1
                vertices[key] = vertex
            }
        }
        var moved: [SIMD3<Int32>: SIMD3<Float>] = [:]
        for (index, entry) in vertices.enumerated() {
            if index % 1024 == 0 && Task.isCancelled { return self }
            let (key, vertex) = entry
            let length = simd_length(vertex.normals)
            // Leave sharp edges fixed if the incident faces do not agree on a surface direction.
            guard length > 0.74 * Float(vertex.uses) else { continue }
            let normal = vertex.normals / length
            if let offset = surfaceCorrection(frames, at: center + vertex.point, normal: normal, maximum: maximum) {
                moved[key] = vertex.point + normal * offset
            }
        }
        var updated = self
        for (index, face) in triangles.enumerated() {
            if index % 1024 == 0 && Task.isCancelled { return self }
            let a = moved[vertexKey(face.a)] ?? face.a
            let b = moved[vertexKey(face.b)] ?? face.b
            let c = moved[vertexKey(face.c)] ?? face.c
            if var aligned = Face(a, b, c), simd_dot(aligned.normal, face.normal) > 0.45 {
                aligned.color = face.color
                aligned.patch = face.patch
                updated.triangles[index] = aligned
            }
        }
        return updated
    }

    func refined(center: SIMD3<Float>, frames: [ColorFrame], budget: Int, quality: ScanQuality) -> RefinedScan {
        var mesh = self
        var preview = self
        let goal = Float(quality.edgeMM / 1000)
        let measurementStep = max(goal, 0.004)
        for scale: Float in [4, 2, 1, 1] {
            if Task.isCancelled || mesh.triangles.count >= budget { break }
            mesh = mesh.splitLongEdges(minimumLength: measurementStep * scale, center: center, frames: frames,
                                       maxFaces: budget, keepPlanes: quality.optimizePlanes)
            if mesh.triangles.count <= 130_000 { preview = mesh }
        }
        if quality.fillToTarget || goal < measurementStep {
            // Below the depth sensor's useful spacing, densification interpolates the measured surface.
            let minimum: Float = quality.fillToTarget ? 0.00005 : goal
            while !Task.isCancelled && mesh.triangles.count < budget {
                let dense = mesh.splitLongEdges(minimumLength: minimum, center: center, frames: [],
                                               maxFaces: budget, keepPlanes: quality.optimizePlanes)
                guard dense.triangles.count > mesh.triangles.count else { break }
                mesh = dense
                if mesh.triangles.count <= 130_000 { preview = mesh }
            }
        }
        return RefinedScan(mesh: mesh, preview: preview)
    }

    private struct Edge: Hashable {
        let low: SIMD3<Int32>
        let high: SIMD3<Int32>

        init(_ a: SIMD3<Float>, _ b: SIMD3<Float>) {
            let a = vertexKey(a)
            let b = vertexKey(b)
            let forward = (a.x, a.y, a.z) < (b.x, b.y, b.z)
            low = forward ? a : b
            high = forward ? b : a
        }
    }

    private struct Candidate {
        var midpoint: SIMD3<Float>
        var normals: SIMD3<Float>
        var uses: Int
        let length: Float
        let firstNormal: SIMD3<Float>
        var planar: Bool
    }

    private func splitLongEdges(minimumLength: Float, center: SIMD3<Float>, frames: [ColorFrame], maxFaces: Int, keepPlanes: Bool) -> ScanMesh {
        var candidates: [Edge: Candidate] = [:]
        let limit = minimumLength * minimumLength
        for (index, face) in triangles.enumerated() {
            if index % 1024 == 0 && Task.isCancelled { return self }
            for (a, b) in [(face.a, face.b), (face.b, face.c), (face.c, face.a)] {
                let length = simd_length_squared(b - a)
                guard length >= limit else { continue }
                let edge = Edge(a, b)
                if var candidate = candidates[edge] {
                    candidate.normals += face.normal
                    candidate.uses += 1
                    candidate.planar = candidate.planar && simd_dot(candidate.firstNormal, face.normal) > 0.999
                    candidates[edge] = candidate
                } else {
                    candidates[edge] = Candidate(midpoint: (a + b) / 2, normals: face.normal, uses: 1, length: length,
                                                 firstNormal: face.normal, planar: true)
                }
            }
        }
        if keepPlanes {
            candidates = candidates.filter { edge in
                !edge.value.planar || (!frames.isEmpty && edge.value.uses != 2)
            }
        }
        let budget = maxFaces - triangles.count
        let allFit = candidates.values.reduce(0) { $0 + $1.uses } <= budget
        let edges = allFit ? Array(candidates) : candidates.sorted { $0.value.length > $1.value.length }
        var splits: [Edge: SIMD3<Float>] = [:]
        splits.reserveCapacity(edges.count)
        var remaining = budget
        for (index, item) in edges.enumerated() {
            if index % 1024 == 0 && Task.isCancelled { return self }
            let (edge, candidate) = item
            guard candidate.uses <= remaining else { continue }
            var point = candidate.midpoint
            let normalLength = simd_length(candidate.normals)
            if normalLength > 0.25 {
                let normal = candidate.normals / normalLength
                let maximumOffset = min(0.024, sqrt(candidate.length) * 0.33)
                if let offset = surfaceCorrection(frames, at: center + point, normal: normal, maximum: maximumOffset) {
                    point += normal * offset
                }
            }
            splits[edge] = point
            remaining -= candidate.uses
        }
        guard !splits.isEmpty else { return self }

        var mesh = ScanMesh()
        mesh.triangles.reserveCapacity(maxFaces - remaining)
        for (index, face) in triangles.enumerated() {
            if index % 1024 == 0 && Task.isCancelled { return self }
            typealias Corner = (point: SIMD3<Float>, uv: SIMD2<Float>)
            let patch = face.patch ?? TexturePatch(index: index)
            let a: Corner = (face.a, patch.a), b: Corner = (face.b, patch.b), c: Corner = (face.c, patch.c)
            func midpoint(_ a: Corner, _ b: Corner) -> Corner? {
                splits[Edge(a.point, b.point)].map { ($0, (a.uv + b.uv) / 2) }
            }
            let ab = midpoint(a, b), bc = midpoint(b, c), ca = midpoint(c, a)
            func add(_ x: Corner, _ y: Corner, _ z: Corner) {
                guard var triangle = Face(x.point, y.point, z.point) else { return }
                triangle.color = face.color
                triangle.patch = TexturePatch(index: patch.index, a: x.uv, b: y.uv, c: z.uv)
                mesh.triangles.append(triangle)
            }
            func one(_ a: Corner, _ b: Corner, _ c: Corner, _ ab: Corner) {
                add(a, ab, c)
                add(ab, b, c)
            }
            func two(_ a: Corner, _ b: Corner, _ c: Corner, _ ab: Corner, _ bc: Corner) {
                add(a, ab, c)
                add(ab, bc, c)
                add(ab, b, bc)
            }
            switch (ab, bc, ca) {
            case let (ab?, bc?, ca?):
                add(a, ab, ca)
                add(ab, b, bc)
                add(ca, bc, c)
                add(ab, bc, ca)
            case let (ab?, bc?, nil): two(a, b, c, ab, bc)
            case let (nil, bc?, ca?): two(b, c, a, bc, ca)
            case let (ab?, nil, ca?): two(c, a, b, ca, ab)
            case let (ab?, nil, nil): one(a, b, c, ab)
            case let (nil, bc?, nil): one(b, c, a, bc)
            case let (nil, nil, ca?): one(c, a, b, ca)
            case (nil, nil, nil):
                var original = face
                original.patch = patch
                mesh.triangles.append(original)
            }
        }
        return mesh
    }
}

private func vertexKey(_ point: SIMD3<Float>) -> SIMD3<Int32> {
    SIMD3<Int32>((point * 100_000).rounded(.toNearestOrAwayFromZero))
}

private func surfaceCorrection(_ frames: [ColorFrame], at point: SIMD3<Float>, normal: SIMD3<Float>, maximum: Float) -> Float? {
    var measurements: [(offset: Float, weight: Float)] = []
    var sum: Float = 0
    for frame in frames {
        guard let sample = frame.surfaceOffset(at: point, normal: normal),
              abs(sample.offset) <= maximum * 1.75 else { continue }
        measurements.append(sample)
        sum += sample.weight
    }
    measurements.sort { $0.offset < $1.offset }
    var weight: Float = 0
    for sample in measurements {
        weight += sample.weight
        if weight >= sum / 2 {
            return min(maximum, max(-maximum, sample.offset))
        }
    }
    return nil
}
