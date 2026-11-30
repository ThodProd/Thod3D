import simd

extension ScanMesh {
    func mergingPlanarFans() -> ScanMesh {
        guard triangles.count >= 4 else { return self }
        typealias Key = SIMD3<Int32>
        func pointKey(_ point: SIMD3<Float>) -> Key {
            Key((point * 20_000).rounded(.toNearestOrAwayFromZero))
        }
        var adjacent: [Key: [Int]] = [:]
        for (index, face) in triangles.enumerated() {
            if index % 1024 == 0 && Task.isCancelled { return self }
            for point in [face.a, face.b, face.c] { adjacent[pointKey(point), default: []].append(index) }
        }
        var removed: Set<Int> = []
        var added: [Face] = []
        for (vertex, fan) in adjacent {
            guard (3...12).contains(fan.count), !fan.contains(where: removed.contains) else { continue }
            if (added.count + removed.count) % 1024 == 0 && Task.isCancelled { return self }
            let normal = triangles[fan[0]].normal
            let origin = triangles[fan[0]].a
            var boundary: [Key: (point: SIMD3<Float>, next: Key)] = [:]
            for index in fan {
                let face = triangles[index]
                guard simd_dot(normal, face.normal) > 0.9975,
                      [face.a, face.b, face.c].allSatisfy({
                          abs(simd_dot($0 - origin, normal)) <= 0.00045
                      }) else { break }
                let points = [face.a, face.b, face.c]
                guard let corner = points.firstIndex(where: { pointKey($0) == vertex }) else { break }
                let a = points[(corner + 1) % 3]
                let b = points[(corner + 2) % 3]
                let key = pointKey(a)
                guard boundary[key] == nil else { break }
                boundary[key] = (a, pointKey(b))
            }
            guard boundary.count == fan.count, let start = boundary.keys.first else { continue }
            var ring: [SIMD3<Float>] = []
            var key = start
            while let edge = boundary.removeValue(forKey: key) {
                ring.append(edge.point)
                key = edge.next
            }
            guard key == start, ring.count == fan.count else { continue }
            // Only retriangulate convex, closed fans. Boundaries and creases are untouched.
            guard ring.indices.allSatisfy({ index in
                let a = ring[index], b = ring[(index + 1) % ring.count], c = ring[(index + 2) % ring.count]
                return simd_dot(simd_cross(b - a, c - b), normal) >= -1e-10
            }) else { continue }
            let replacement = (1..<(ring.count - 1)).compactMap { index in Face(ring[0], ring[index], ring[index + 1]) }
            guard replacement.count == fan.count - 2,
                  replacement.allSatisfy({ simd_dot(normal, $0.normal) > 0.99 }) else { continue }
            removed.formUnion(fan)
            added.append(contentsOf: replacement)
        }
        guard !removed.isEmpty else { return self }
        var result = ScanMesh()
        result.triangles.reserveCapacity(triangles.count - removed.count + added.count)
        for (index, face) in triangles.enumerated() where !removed.contains(index) {
            result.triangles.append(face)
        }
        result.triangles.append(contentsOf: added)
        return result
    }
}
