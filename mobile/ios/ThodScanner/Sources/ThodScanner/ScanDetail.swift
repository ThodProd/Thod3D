import simd

enum ScanDetail: String, CaseIterable, Identifiable, Sendable {
    case standard = "Стандарт"
    case high = "Высокая"

    static let maxFaces = 230_000
    var id: Self { self }
}

extension ScanMesh {
    func refined(center: SIMD3<Float>, frames: [ColorFrame]) -> ScanMesh {
        var mesh = self
        for minimumLength: Float in [0.014, 0.020] {
            if Task.isCancelled || mesh.triangles.count >= ScanDetail.maxFaces { break }
            mesh = mesh.splitLongEdges(minimumLength: minimumLength, center: center, frames: frames)
        }
        return mesh
    }

    private struct Edge: Hashable {
        let low: SIMD3<Int32>
        let high: SIMD3<Int32>

        init(_ a: SIMD3<Float>, _ b: SIMD3<Float>) {
            func key(_ v: SIMD3<Float>) -> SIMD3<Int32> { SIMD3<Int32>((v * 4000).rounded(.toNearestOrAwayFromZero)) }
            let a = key(a)
            let b = key(b)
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
    }

    private func splitLongEdges(minimumLength: Float, center: SIMD3<Float>, frames: [ColorFrame]) -> ScanMesh {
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
                    candidates[edge] = candidate
                } else {
                    candidates[edge] = Candidate(midpoint: (a + b) / 2, normals: face.normal, uses: 1, length: length)
                }
            }
        }
        let budget = ScanDetail.maxFaces - triangles.count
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
                var weights: Float = 0
                var offset: Float = 0
                let maximumOffset = min(0.024, sqrt(candidate.length) * 0.33)
                for frame in frames {
                    guard let sample = frame.surfaceOffset(at: center + point, normal: normal),
                          abs(sample.offset) <= maximumOffset * 1.75 else { continue }
                    weights += sample.weight
                    offset += sample.offset * sample.weight
                }
                if weights > 0 {
                    point += normal * min(maximumOffset, max(-maximumOffset, offset / weights))
                }
            }
            splits[edge] = point
            remaining -= candidate.uses
        }
        guard !splits.isEmpty else { return self }

        var mesh = ScanMesh()
        mesh.triangles.reserveCapacity(ScanDetail.maxFaces - remaining)
        for (index, face) in triangles.enumerated() {
            if index % 1024 == 0 && Task.isCancelled { return self }
            let a = face.a, b = face.b, c = face.c
            let ab = splits[Edge(a, b)], bc = splits[Edge(b, c)], ca = splits[Edge(c, a)]
            func add(_ x: SIMD3<Float>, _ y: SIMD3<Float>, _ z: SIMD3<Float>) {
                guard var triangle = Face(x, y, z) else { return }
                triangle.color = face.color
                mesh.triangles.append(triangle)
            }
            func one(_ a: SIMD3<Float>, _ b: SIMD3<Float>, _ c: SIMD3<Float>, _ ab: SIMD3<Float>) {
                add(a, ab, c)
                add(ab, b, c)
            }
            func two(_ a: SIMD3<Float>, _ b: SIMD3<Float>, _ c: SIMD3<Float>, _ ab: SIMD3<Float>, _ bc: SIMD3<Float>) {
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
            case (nil, nil, nil): mesh.triangles.append(face)
            }
        }
        return mesh
    }
}
