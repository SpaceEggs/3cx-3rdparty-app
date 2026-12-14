import AppKit
import Foundation
import UserNotifications

private let mainBundleId = "com.thirdparty.softphone"
private let categoryId = "INCOMING_CALL"
private let actionAnswer = "ANSWER"
private let actionDecline = "DECLINE"

private struct Command: Decodable {
    let cmd: String
    let id: String?
    let title: String?
    let subtitle: String?
    let body: String?
}

private let stdoutLock = NSLock()
private func emit(_ payload: [String: String]) {
    guard let data = try? JSONSerialization.data(withJSONObject: payload),
          var line = String(data: data, encoding: .utf8) else { return }
    line.append("\n")
    stdoutLock.lock()
    defer { stdoutLock.unlock() }
    if let bytes = line.data(using: .utf8) {
        FileHandle.standardOutput.write(bytes)
    }
}

private func activateMainApp() {
    DispatchQueue.main.async {
        let mainAppUrl = Bundle.main.bundleURL
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        if mainAppUrl.pathExtension == "app" {
            let config = NSWorkspace.OpenConfiguration()
            config.activates = true
            NSWorkspace.shared.openApplication(at: mainAppUrl, configuration: config) { _, _ in }
        } else if let app = NSRunningApplication.runningApplications(withBundleIdentifier: mainBundleId).first {
            app.activate(options: [.activateAllWindows])
        }
    }
}

final class NotifierDelegate: NSObject, NSApplicationDelegate, UNUserNotificationCenterDelegate {
    private let center = UNUserNotificationCenter.current()
    private var activeIds = Set<String>()

    func applicationDidFinishLaunching(_ notification: Notification) {
        center.delegate = self
        let answer = UNNotificationAction(
            identifier: actionAnswer,
            title: "接听",
            options: []
        )
        let decline = UNNotificationAction(
            identifier: actionDecline,
            title: "挂断",
            options: [.destructive]
        )
        let category = UNNotificationCategory(
            identifier: categoryId,
            actions: [answer, decline],
            intentIdentifiers: [],
            options: [.customDismissAction]
        )
        center.setNotificationCategories([category])
        startReader()
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .list, .sound])
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let callId = response.notification.request.identifier
        activeIds.remove(callId)
        switch response.actionIdentifier {
        case actionAnswer:
            emit(["action": "answer", "call_id": callId])
            activateMainApp()
        case actionDecline:
            emit(["action": "decline", "call_id": callId])
        case UNNotificationDefaultActionIdentifier:
            emit(["action": "open", "call_id": callId])
            activateMainApp()
        default:
            break
        }
        completionHandler()
    }

    private func startReader() {
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            while let line = readLine(strippingNewline: true) {
                guard let data = line.data(using: .utf8),
                      let command = try? JSONDecoder().decode(Command.self, from: data) else {
                    continue
                }
                DispatchQueue.main.async {
                    self?.handle(command)
                }
            }
            DispatchQueue.main.async {
                self?.cleanupAndExit()
            }
        }
    }

    private func handle(_ command: Command) {
        switch command.cmd {
        case "request":
            center.requestAuthorization(options: [.alert, .sound, .badge]) { _, _ in }
        case "show":
            guard let id = command.id, !id.isEmpty else { return }
            let content = UNMutableNotificationContent()
            content.title = command.title ?? "3CX 来电"
            if let subtitle = command.subtitle, !subtitle.isEmpty {
                content.subtitle = subtitle
            }
            content.body = command.body ?? ""
            content.sound = .default
            content.categoryIdentifier = categoryId
            content.interruptionLevel = .timeSensitive
            activeIds.insert(id)
            let request = UNNotificationRequest(identifier: id, content: content, trigger: nil)
            center.add(request) { _ in }
        case "close":
            guard let id = command.id, !id.isEmpty else { return }
            activeIds.remove(id)
            center.removePendingNotificationRequests(withIdentifiers: [id])
            center.removeDeliveredNotifications(withIdentifiers: [id])
        default:
            break
        }
    }

    private func cleanupAndExit() {
        let ids = Array(activeIds)
        if !ids.isEmpty {
            center.removePendingNotificationRequests(withIdentifiers: ids)
            center.removeDeliveredNotifications(withIdentifiers: ids)
        }
        NSApp.terminate(nil)
    }
}

let app = NSApplication.shared
let delegate = NotifierDelegate()
app.delegate = delegate
app.run()
