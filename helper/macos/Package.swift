// swift-tools-version: 6.2

import PackageDescription

let package = Package(
    name: "GenmubotComputerUse",
    platforms: [.macOS(.v14)],
    targets: [
        .executableTarget(
            name: "GenmubotComputerUse",
            path: "Sources/GenmubotComputerUse",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .testTarget(
            name: "GenmubotComputerUseTests",
            dependencies: ["GenmubotComputerUse"],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
