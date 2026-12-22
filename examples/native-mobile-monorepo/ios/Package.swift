// swift-tools-version:5.9
import PackageDescription

let package = Package(
    name: "Payments",
    platforms: [.macOS(.v13), .iOS(.v16)],
    products: [.library(name: "Payments", targets: ["Payments"])],
    targets: [
        .target(name: "Payments"),
        .testTarget(name: "PaymentsTests", dependencies: ["Payments"]),
    ]
)
