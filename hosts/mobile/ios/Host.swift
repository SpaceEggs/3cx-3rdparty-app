import UIKit
import AVFoundation
import CallKit
import PushKit

// Blueprint for the application target. The adapter owns the stable
// CallId <-> UUID map and consumes MobileHost actions on serial queues.
// The NSH target supplies NshAppView and its bundled-module factory.
protocol ProcessHost {
    func replaceVoIPToken(_ token: Data?)
    // Authenticate locally, reject stale generations and duplicate calls.
    // ReportIncoming runs immediately. RecoverTunnel uses a separate queue.
    func receive(_ payload: PKPushPayload, locked: Bool,
                 report: @escaping (UUID, CXCallUpdate) -> Void,
                 ignored: @escaping () -> Void)
    func reportFailed(_ id: UUID)
    func command(_ id: UUID, answer: Bool, request: UUID, done: @escaping (Bool) -> Void)
    func resetProvider()
    func audioActive(_ active: Bool)
    func dispatchUI(_ json: String) -> String
}

final class IncomingHost: NSObject, PKPushRegistryDelegate, CXProviderDelegate {
    private let host: ProcessHost
    private let registry = PKPushRegistry(queue: .main)
    private let provider = CXProvider(configuration: CXProviderConfiguration())
    init(host: ProcessHost) {
        self.host = host
        super.init()
        provider.setDelegate(self, queue: .main)
        registry.delegate = self
        registry.desiredPushTypes = [.voIP]
    }

    // Invoke only on scene creation. AppDelegate retains IncomingHost.
    func mount(makeView: (@escaping (String) -> String) -> NshAppView) -> NshAppView {
        makeView(host.dispatchUI)
    }

    func pushRegistry(_ registry: PKPushRegistry, didUpdate credentials: PKPushCredentials,
                      for type: PKPushType) {
        if type == .voIP { host.replaceVoIPToken(credentials.token) }
    }
    func pushRegistry(_ registry: PKPushRegistry, didInvalidatePushTokenFor type: PKPushType) {
        if type == .voIP { host.replaceVoIPToken(nil) }
    }
    func pushRegistry(_ registry: PKPushRegistry, didReceiveIncomingPushWith payload: PKPushPayload,
                      for type: PKPushType, completion: @escaping () -> Void) {
        guard type == .voIP else { completion(); return }
        // Treat uncertain screen state as locked. Build updates solely from
        // privacy-filtered Caller fields, with a generic handle if hidden.
        host.receive(payload, locked: UIApplication.shared.applicationState != .active,
                     report: { [self] uuid, update in
            provider.reportNewIncomingCall(with: uuid, update: update) { error in
                if error != nil { self.host.reportFailed(uuid) }
                completion()
            }
        }, ignored: completion)
    }

    func endSystemCall(_ id: UUID, reason: CXCallEndedReason) {
        provider.reportCall(with: id, endedAt: Date(), reason: reason)
    }
    func providerDidReset(_ provider: CXProvider) { host.resetProvider() }
    func provider(_ provider: CXProvider, perform action: CXAnswerCallAction) {
        host.command(action.callUUID, answer: true, request: action.uuid) {
            $0 ? action.fulfill() : action.fail()
        }
    }
    func provider(_ provider: CXProvider, perform action: CXEndCallAction) {
        host.command(action.callUUID, answer: false, request: action.uuid) {
            $0 ? action.fulfill() : action.fail()
        }
    }
    func provider(_ provider: CXProvider, didActivate session: AVAudioSession) {
        host.audioActive(true)
    }
    func provider(_ provider: CXProvider, didDeactivate session: AVAudioSession) {
        host.audioActive(false)
    }
}
