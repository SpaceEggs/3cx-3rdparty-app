import AppKit

// The macOS icon occupies 824 points of a 1024 canvas. Two cubic segments
// per corner ease from the straight edges into the diagonal.
let args = CommandLine.arguments
let tray = args.count == 4 && args[3] == "--tray"
let size = tray ? 36 : 1024
let logo = args[1] == "--dark-logo" || args[1] == "--light-logo"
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
if logo {
    // Match the 36 pt header mark and its 21 pt handset (24-unit SVG viewBox).
    let dark = args[1] == "--dark-logo"
    context.setFillColor(CGColor(srgbRed: dark ? 20/255 : 0, green: dark ? 155/255 : 122/255, blue: 1, alpha: 1))
    context.fill(square)
    context.translateBy(x: 412, y: 412)
    let scale: CGFloat = 824 * 21 / (36 * 24)
    context.scaleBy(x: scale, y: -scale)
    context.translateBy(x: -12, y: -12)
    context.move(to: CGPoint(x: 5, y: 2))
    context.addQuadCurve(to: CGPoint(x: 3, y: 9), control: CGPoint(x: 1, y: 4))
    context.addQuadCurve(to: CGPoint(x: 15, y: 21), control: CGPoint(x: 6, y: 17))
    context.addQuadCurve(to: CGPoint(x: 22, y: 18), control: CGPoint(x: 20, y: 23))
    context.addLine(to: CGPoint(x: 17, y: 14))
    context.addLine(to: CGPoint(x: 14, y: 16))
    context.addQuadCurve(to: CGPoint(x: 8, y: 10), control: CGPoint(x: 10, y: 14))
    context.addLine(to: CGPoint(x: 10, y: 7))
    context.closePath()
    context.setLineJoin(.round)
    context.setLineWidth(2)
    context.setFillColor(CGColor(gray: 1, alpha: 1))
    context.setStrokeColor(CGColor(gray: 1, alpha: 1))
    context.drawPath(using: .fillStroke)
} else {
    NSImage(contentsOfFile: args[1])!.draw(in: square)
}
try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: args[2]))
