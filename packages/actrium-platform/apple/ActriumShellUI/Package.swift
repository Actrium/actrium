// swift-tools-version: 5.9
import PackageDescription

/// Shared shell UI: the window chrome, tab strip and address bar the macOS app
/// and the iOS app both render, so the two shells stay one implementation.
///
/// The package holds platform-agnostic SwiftUI plus the small shims that paper
/// over AppKit/UIKit differences; AppKit-only pieces (NSView titlebar, CALayer
/// transitions, NSOutlineView sidebar) stay with each host and are adapted
/// there.
let package = Package(
    name: "ActriumShellUI",
    platforms: [
        .macOS(.v12),
        .iOS(.v15),
    ],
    products: [
        .library(name: "ActriumShellUI", targets: ["ActriumShellUI"]),
    ],
    targets: [
        .target(
            name: "ActriumShellUI",
            path: "Sources/ActriumShellUI"
        ),
    ]
)
