// Draws the disk image's window background: assets/macos/dmg-background.tiff (1x and 2x in one file).
// Run from the repository root after changing it: swift assets/macos/dmg-background.swift
// The icon positions in dmg.sh go with it: app at (150, 160), Applications at (410, 160), window 560 x 360.
import AppKit

let size = CGSize(width: 560, height: 360)

func draw(scale: CGFloat) -> Data {
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: Int(size.width * scale), pixelsHigh: Int(size.height * scale),
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    rep.size = size
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let g = NSGraphicsContext.current!.cgContext
    // top-left origin, like the Finder's icon positions
    g.translateBy(x: 0, y: size.height)
    g.scaleBy(x: 1, y: -1)

    // a mid-tone sky, so the Finder's labels read in light and in dark mode
    let sky = CGGradient(
        colorsSpace: CGColorSpaceCreateDeviceRGB(),
        colors: [
            CGColor(red: 0.49, green: 0.66, blue: 0.90, alpha: 1),
            CGColor(red: 0.66, green: 0.60, blue: 0.89, alpha: 1),
        ] as CFArray, locations: [0, 1])!
    g.drawLinearGradient(sky, start: .zero, end: CGPoint(x: size.width, y: size.height), options: [])

    // soft clouds
    g.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 0.10))
    for (x, y, r) in [(70.0, 318.0, 70.0), (150, 345, 60), (470, 30, 64), (540, 60, 50), (300, 372, 54)] {
        g.fillEllipse(in: CGRect(x: x - r, y: y - r, width: 2 * r, height: 2 * r))
    }

    // a pad under each icon
    g.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 0.16))
    for x in [150.0, 410.0] {
        g.addPath(CGPath(roundedRect: CGRect(x: x - 82, y: 82, width: 164, height: 172),
                         cornerWidth: 30, cornerHeight: 30, transform: nil))
    }
    g.fillPath()

    // the arrow: a dashed swoosh with one loop, from the app to the folder
    let white = CGColor(red: 1, green: 1, blue: 1, alpha: 0.95)
    g.setStrokeColor(white)
    g.setLineWidth(5)
    g.setLineCap(.round)
    g.setLineJoin(.round)
    let tail = CGMutablePath()
    tail.move(to: CGPoint(x: 236, y: 178))
    tail.addCurve(to: CGPoint(x: 293, y: 158), control1: CGPoint(x: 254, y: 198), control2: CGPoint(x: 292, y: 188))
    tail.addCurve(to: CGPoint(x: 276, y: 130), control1: CGPoint(x: 294, y: 140), control2: CGPoint(x: 287, y: 129))
    tail.addCurve(to: CGPoint(x: 263, y: 150), control1: CGPoint(x: 266, y: 131), control2: CGPoint(x: 260, y: 140))
    tail.addCurve(to: CGPoint(x: 318, y: 166), control1: CGPoint(x: 268, y: 170), control2: CGPoint(x: 296, y: 176))
    g.addPath(tail)
    g.setLineDash(phase: 0, lengths: [0.5, 9.5])
    g.strokePath()
    g.setLineDash(phase: 0, lengths: [])
    let head = CGMutablePath()
    head.move(to: CGPoint(x: 307, y: 153))
    head.addLine(to: CGPoint(x: 323, y: 164))
    head.addLine(to: CGPoint(x: 309, y: 177))
    g.addPath(head)
    g.strokePath()

    // sparkles
    g.setFillColor(white)
    for (x, y, r) in [(240.0, 134.0, 6.0), (322.0, 206.0, 5.0), (308.0, 122.0, 3.5)] {
        let s = CGMutablePath()
        s.move(to: CGPoint(x: x, y: y - r))
        s.addQuadCurve(to: CGPoint(x: x + r, y: y), control: CGPoint(x: x, y: y))
        s.addQuadCurve(to: CGPoint(x: x, y: y + r), control: CGPoint(x: x, y: y))
        s.addQuadCurve(to: CGPoint(x: x - r, y: y), control: CGPoint(x: x, y: y))
        s.addQuadCurve(to: CGPoint(x: x, y: y - r), control: CGPoint(x: x, y: y))
        g.addPath(s)
    }
    g.fillPath()

    // the caption, in the rounded system font
    var font = NSFont.systemFont(ofSize: 15, weight: .semibold)
    if let rounded = font.fontDescriptor.withDesign(.rounded) {
        font = NSFont(descriptor: rounded, size: 15) ?? font
    }
    let text = NSAttributedString(
        string: "drag me into Applications",
        attributes: [.font: font, .foregroundColor: NSColor(white: 1, alpha: 0.92), .kern: 0.3])
    let w = text.size().width
    g.saveGState()
    g.translateBy(x: (size.width - w) / 2, y: 312)
    g.scaleBy(x: 1, y: -1)
    text.draw(at: .zero)
    g.restoreGState()

    NSGraphicsContext.current = nil
    return rep.representation(using: .png, properties: [:])!
}

let tmp = FileManager.default.temporaryDirectory
let one = tmp.appendingPathComponent("dmg-background.png")
let two = tmp.appendingPathComponent("dmg-background@2x.png")
try draw(scale: 1).write(to: one)
try draw(scale: 2).write(to: two)
let tiffutil = Process()
tiffutil.executableURL = URL(fileURLWithPath: "/usr/bin/tiffutil")
tiffutil.arguments = ["-cathidpicheck", one.path, two.path, "-out", "assets/macos/dmg-background.tiff"]
try tiffutil.run()
tiffutil.waitUntilExit()
print("wrote assets/macos/dmg-background.tiff")
