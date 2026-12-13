import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

// Renders ui/public/icon.svg (512 viewBox) as PNG. Keep the drawing in step with that file.
//   swift tools/render-logo.swift <out.png> [size] [--rounded]
// App icon: 1024, full-bleed, no alpha (iOS masks the corners). In-app logo: --rounded, with alpha.
let args = CommandLine.arguments
let size = args.count > 2 ? Int(args[2]) ?? 1024 : 1024, k = CGFloat(size) / 512
let rounded = args.contains("--rounded")
let cs = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0, space: cs,
                    bitmapInfo: (rounded ? CGImageAlphaInfo.premultipliedLast : CGImageAlphaInfo.noneSkipLast).rawValue)!
ctx.translateBy(x: 0, y: CGFloat(size)); ctx.scaleBy(x: k, y: -k) // SVG coordinates
if rounded { // <rect rx="112">
    ctx.addPath(CGPath(roundedRect: CGRect(x: 0, y: 0, width: 512, height: 512), cornerWidth: 112, cornerHeight: 112, transform: nil)); ctx.clip()
}
func rgb(_ h: UInt32) -> CGColor { CGColor(srgbRed: CGFloat(h >> 16 & 255) / 255, green: CGFloat(h >> 8 & 255) / 255, blue: CGFloat(h & 255) / 255, alpha: 1) }
let grad = CGGradient(colorsSpace: cs, colors: [rgb(0xeb9862), rgb(0xb24f2c)] as CFArray, locations: [0, 1])!
ctx.drawLinearGradient(grad, start: .zero, end: CGPoint(x: 512, y: 512), options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
// M256 104 96 236v172a24 24 0 0 0 24 24h96V320h80v112h96a24 24 0 0 0 24-24V236z
let p = CGMutablePath()
p.move(to: CGPoint(x: 256, y: 104)); p.addLine(to: CGPoint(x: 96, y: 236)); p.addLine(to: CGPoint(x: 96, y: 408))
p.addArc(center: CGPoint(x: 120, y: 408), radius: 24, startAngle: .pi, endAngle: .pi / 2, clockwise: true)
p.addLine(to: CGPoint(x: 216, y: 432)); p.addLine(to: CGPoint(x: 216, y: 320)); p.addLine(to: CGPoint(x: 296, y: 320))
p.addLine(to: CGPoint(x: 296, y: 432)); p.addLine(to: CGPoint(x: 392, y: 432))
p.addArc(center: CGPoint(x: 392, y: 408), radius: 24, startAngle: .pi / 2, endAngle: 0, clockwise: true)
p.addLine(to: CGPoint(x: 416, y: 236)); p.closeSubpath()
ctx.setStrokeColor(rgb(0xffffff)); ctx.setLineWidth(32); ctx.setLineJoin(.round)
ctx.addPath(p); ctx.strokePath()
ctx.setFillColor(rgb(0xffffff)); ctx.fillEllipse(in: CGRect(x: 256 - 34, y: 250 - 34, width: 68, height: 68))
let url = URL(fileURLWithPath: args[1])
let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(dest, ctx.makeImage()!, nil); precondition(CGImageDestinationFinalize(dest))
