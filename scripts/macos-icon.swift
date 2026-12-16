import AppKit

// The macOS icon occupies 824 points of a 1024 canvas. Two cubic segments
// per corner ease from the straight edges into the diagonal.
let args = CommandLine.arguments
let tray = args.count == 4 && args[3] == "--tray"
let size = tray ? 36 : 1024
let image = NSImage(contentsOfFile: args[1])!
let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
let context = NSGraphicsContext.current!.cgContext
context.interpolationQuality = .high
if tray {
    context.scaleBy(x: 36.0 / 824, y: 36.0 / 824)
} else {
    context.translateBy(x: 100, y: 100)
}
let square = CGRect(x: 0, y: 0, width: 824, height: 824)
context.saveGState()
context.move(to: CGPoint(x: 248, y: 0))
for _ in 0..<4 {
    context.addLine(to: CGPoint(x: 576, y: 0))
    context.addCurve(to: CGPoint(x: 770, y: 54),
        control1: CGPoint(x: 678, y: 0), control2: CGPoint(x: 725, y: 9))
    context.addCurve(to: CGPoint(x: 824, y: 248),
        control1: CGPoint(x: 815, y: 99), control2: CGPoint(x: 824, y: 146))
    context.translateBy(x: 824, y: 0)
    context.rotate(by: .pi / 2)
}
context.closePath()
context.restoreGState()
context.clip()
image.draw(in: square)
try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: args[2]))
