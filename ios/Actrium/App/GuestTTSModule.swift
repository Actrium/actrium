import Foundation
import React

@objc(GuestTTS)
final class GuestTTSModule: NSObject {
    @MainActor private lazy var playback = GuestTTSPlayback()

    @objc(speak:text:locale:voice:resolver:rejecter:)
    func speak(
        _ sessionId: String, text: String, locale: String?, voice: String,
        resolver resolve: @escaping RCTPromiseResolveBlock, rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        DispatchQueue.main.async {
            guard let preference = GuestTTSVoice(rawValue: voice) else {
                reject("invalid_voice", "Invalid text-to-speech voice preference.", nil)
                return
            }
            do {
                try self.playback.speak(sessionId: sessionId, text: text, locale: locale, voice: preference) {
                    if $0 == .failed {
                        reject("tts_failed", "tts_failed: Text-to-speech playback stopped reporting progress.", nil)
                    } else {
                        resolve(["status": $0.rawValue])
                    }
                }
            } catch let error as GuestTTSError {
                reject(error.rawValue, "\(error.rawValue): \(error.localizedDescription)", error)
            } catch {
                reject("tts_failed", "Could not start text-to-speech playback.", error)
            }
        }
    }

    @objc(stop:resolver:rejecter:)
    func stop(
        _ sessionId: String, resolver resolve: @escaping RCTPromiseResolveBlock, rejecter _: @escaping RCTPromiseRejectBlock
    ) {
        DispatchQueue.main.async {
            self.playback.stop(sessionId: sessionId)
            resolve(nil)
        }
    }

    /// Called on the module queue when `RuntimeInstance.destroy()` invalidates the bridge.
    @objc func invalidate() {
        DispatchQueue.main.async {
            self.playback.releaseAll()
        }
    }

    @objc static func requiresMainQueueSetup() -> Bool { false }
}
