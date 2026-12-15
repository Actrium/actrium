import ActriumIPC
import Foundation

extension RendererProcessPool {
    func handleNativeActivity(_ name: String, json: String, tab: String, worker: Worker) -> Bool {
        guard name == RendererActivityCall.begin || name == RendererActivityCall.end else { return false }
        guard let tabId = UUID(uuidString: tab), self.worker(for: tabId) === worker,
              let call = RendererActivityCall(json: json) else { return true }
        if name == RendererActivityCall.end {
            guard matchesDocument(tabId, reloadKey: call.reloadKey) else { return true }
            worker.nativeActivities[tabId]?.remove(call.id)
            if worker.nativeActivities[tabId]?.isEmpty == true { worker.nativeActivities.removeValue(forKey: tabId) }
            return true
        }
        let admitted = matchesDocument(tabId, reloadKey: call.reloadKey)
        if admitted { worker.nativeActivities[tabId, default: []].insert(call.id) }
        do {
            try worker.connection.sendHostEvent(
                name: admitted ? RendererActivityCall.granted : RendererActivityCall.denied, userInfoJSON: json, tabId: tab
            )
        } catch {
            if admitted { worker.nativeActivities[tabId]?.remove(call.id) }
            AppLogger.reactNative.error("Could not acknowledge Renderer activity: \(error)")
        }
        return true
    }
}
