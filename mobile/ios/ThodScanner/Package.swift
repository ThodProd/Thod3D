// swift-tools-version: 6.0

import PackageDescription

let package = Package(
    name: "ThodScanner",
    platforms: [
        .iOS(.v15),
    ],
    products: [
        // An xtool project should contain exactly one library product,
        // representing the main app.
        .library(
            name: "ThodScanner",
            targets: ["ThodScanner"]
        ),
    ],
    targets: [
        .target(
            name: "ThodScanner"
        ),
    ]
)
