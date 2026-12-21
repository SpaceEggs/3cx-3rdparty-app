// The signed service supplies one length-delimited audio file, followed by
// single-byte controls. No file paths or network credentials reach this process.
import Foundation
import AVFoundation

guard CommandLine.arguments.count == 2, let count = Int(CommandLine.arguments[1]),
      count > 0, count <= 128 * 1024 * 1024 else { exit(1) }
let input = FileHandle.standardInput
let audio = input.readData(ofLength: count)
guard audio.count == count, let player = try? AVAudioPlayer(data: audio),
      player.duration.isFinite, player.duration > 0, player.play() else { exit(1) }

var paused = false
func report() {
    let state = paused ? "paused" : (player.isPlaying ? "playing" : "ended")
    let info: [String: Any] = ["state": state, "position": player.currentTime, "duration": player.duration]
    guard var data = try? JSONSerialization.data(withJSONObject: info) else { exit(1) }
    data.append(10)
    FileHandle.standardOutput.write(data)
    if state == "ended" { exit(0) }
}

report()
let timer = Timer.scheduledTimer(withTimeInterval: 0.2, repeats: true) { _ in
    if !paused { report() }
}
input.readabilityHandler = { handle in
    let controls = handle.availableData
    DispatchQueue.main.async {
        if controls.isEmpty { exit(0) }
        for command in controls {
            switch command {
            case 0: player.pause(); paused = true
            case 1:
                guard player.play() else { exit(1) }
                paused = false
            default: exit(1)
            }
        }
        report()
    }
}
RunLoop.main.run()
