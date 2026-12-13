import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

// Coordinates are in the 1024 px master, with the origin at top left.
let space = CGColorSpace(name: CGColorSpace.sRGB)!

func color(_ hex: UInt32) -> CGColor {
    let components = [16, 8, 0].map { CGFloat((hex >> $0) & 255) / 255 }
    return CGColor(colorSpace: space, components: components + [1])!
}

func rounded(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ r: CGFloat) -> CGPath {
    CGPath(roundedRect: CGRect(x: x, y: y, width: w, height: h),
           cornerWidth: r, cornerHeight: r, transform: nil)
}

func drawIcon(_ size: Int) -> CGImage {
    let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8,
                        bytesPerRow: 4 * size, space: space,
                        bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                            CGImageAlphaInfo.premultipliedLast.rawValue)!
    let scale = CGFloat(size) / 1024
    let small = size <= 32
    ctx.translateBy(x: 0, y: CGFloat(size))
    ctx.scaleBy(x: scale, y: -scale)

    func gradient(_ path: CGPath, _ top: UInt32, _ bottom: UInt32) {
        let bounds = path.boundingBox
        let fill = CGGradient(colorsSpace: space, colors: [color(top), color(bottom)] as CFArray,
                              locations: [0, 1])!
        ctx.saveGState()
        ctx.addPath(path)
        ctx.clip()
        ctx.drawLinearGradient(fill, start: CGPoint(x: 0, y: bounds.minY),
                               end: CGPoint(x: 0, y: bounds.maxY), options: [])
        ctx.restoreGState()
    }

    if small {
        ctx.setFillColor(color(0x171C24))
        ctx.addPath(rounded(64, 64, 896, 896, 192))
        ctx.fillPath()
    } else {
        gradient(rounded(64, 64, 896, 896, 208), 0x687483, 0x07090D)
        gradient(rounded(72, 72, 880, 880, 200), 0x323B48, 0x0B0E14)
    }

    // Clip the lower rails against parallel diagonal cuts, preserving sharp tips.
    func rail(y: CGFloat, leftTop: CGFloat, leftBottom: CGFloat,
              rightTop: CGFloat, rightBottom: CGFloat, changed: Bool = false) {
        ctx.saveGState()
        ctx.move(to: CGPoint(x: leftTop, y: y))
        ctx.addLine(to: CGPoint(x: rightTop, y: y))
        ctx.addLine(to: CGPoint(x: rightBottom, y: y + 192))
        ctx.addLine(to: CGPoint(x: leftBottom, y: y + 192))
        ctx.closePath()
        ctx.clip()
        let body = rounded(192, y, 640, 192, small ? 0 : 40)
        if small {
            ctx.setFillColor(color(changed ? 0xFF8B78 : 0x64E3BF))
            ctx.fill(body.boundingBox)
        } else {
            gradient(body, changed ? 0xFFB399 : 0xA8FDE0, changed ? 0xF45B48 : 0x2AC99F)
            ctx.addPath(body)
            ctx.clip()
            ctx.setFillColor(color(changed ? 0xFFD6C8 : 0xDAFFF2))
            ctx.fill(CGRect(x: 192, y: y, width: 640, height: 8))
            ctx.setFillColor(color(changed ? 0xAD3A31 : 0x12876E))
            ctx.fill(CGRect(x: 192, y: y + 180, width: 640, height: 12))
        }
        ctx.restoreGState()
    }
    rail(y: 256, leftTop: 192, leftBottom: 192, rightTop: 832, rightBottom: 832)
    rail(y: 512, leftTop: 192, leftBottom: 192, rightTop: 576, rightBottom: 448)
    rail(y: 576, leftTop: 640, leftBottom: 512, rightTop: 832, rightBottom: 832, changed: true)
    return ctx.makeImage()!
}

func png(_ size: Int) throws -> Data {
    let data = NSMutableData()
    guard let output = CGImageDestinationCreateWithData(data, UTType.png.identifier as CFString, 1, nil)
        else { throw CocoaError(.fileWriteUnknown) }
    CGImageDestinationAddImage(output, drawIcon(size), nil)
    guard CGImageDestinationFinalize(output) else { throw CocoaError(.fileWriteUnknown) }
    return data as Data
}

// macOS decodes ic04 and ic05 as planar ARGB. Use literal runs of up to 128
// bytes in each channel. These two tiny slots need no repeated-byte runs.
func smallIcon(_ size: Int) -> Data {
    let image = drawIcon(size)
    let rgba = image.dataProvider!.data! as Data
    var result = Data("ARGB".utf8)
    for channel in [3, 0, 1, 2] {
        for pixel in 0..<(size * size) {
            if pixel % 128 == 0 {
                result.append(UInt8(min(128, size * size - pixel) - 1))
            }
            let offset = pixel * 4
            let alpha = Int(rgba[offset + 3])
            var component = Int(rgba[offset + channel])
            if channel != 3 && alpha > 0 {
                component = (component * 255 + alpha / 2) / alpha
            }
            result.append(UInt8(clamping: component))
        }
    }
    return result
}

// Each ICNS chunk has a four-character type and a big-endian size including its header.
func chunk(_ type: String, _ payload: Data) -> Data {
    var length = UInt32(payload.count + 8).bigEndian
    return Data(type.utf8) + withUnsafeBytes(of: &length) { Data($0) } + payload
}

guard CommandLine.arguments.count == 2 else {
    fputs("Usage: swift generate_icon.swift <output.png | AppIcon.icns>\n", stderr)
    exit(1)
}
let output = URL(fileURLWithPath: CommandLine.arguments[1])
if output.pathExtension == "icns" {
    var payload = Data()
    let slots = [(16, "ic04", "ic11"), (32, "ic05", "ic12"), (128, "ic07", "ic13"),
                 (256, "ic08", "ic14"), (512, "ic09", "ic10")]
    for (points, standard, retina) in slots {
        let standardImage = points <= 32 ? smallIcon(points) : try png(points)
        payload += chunk(standard, standardImage)
        payload += try chunk(retina, png(points * 2))
    }
    try chunk("icns", payload).write(to: output, options: .atomic)
} else {
    try png(1024).write(to: output, options: .atomic)
}
