import AppKit

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func waitUntil(timeout: TimeInterval, _ ready: () -> Bool) -> Bool {
    let deadline = ProcessInfo.processInfo.systemUptime + timeout
    while !ready() {
        if ProcessInfo.processInfo.systemUptime >= deadline { return false }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.1))
    }
    return true
}

let arguments = CommandLine.arguments
guard arguments.count == 3 else { fail("Expected quit <bundle-id> or wait <app-path>.") }

switch arguments[1] {
case "quit":
    let instances = NSRunningApplication.runningApplications(withBundleIdentifier: arguments[2])
    for instance in instances where !instance.isTerminated {
        _ = instance.terminate()
    }
    guard waitUntil(timeout: 20, { instances.allSatisfy { $0.isTerminated } }) else {
        fail("Actrium did not quit normally. Close it before restarting.")
    }
case "wait":
    let target = URL(fileURLWithPath: arguments[2]).resolvingSymlinksInPath().standardizedFileURL
    guard let identifier = Bundle(url: target)?.bundleIdentifier else {
        fail("Cannot read the bundle identifier at \(target.path).")
    }
    guard waitUntil(timeout: 10, {
        NSRunningApplication.runningApplications(withBundleIdentifier: identifier).contains {
            $0.bundleURL?.resolvingSymlinksInPath().standardizedFileURL == target && !$0.isTerminated
        }
    }) else { fail("Timed out waiting for \(target.path).") }
default:
    fail("Expected quit <bundle-id> or wait <app-path>.")
}
