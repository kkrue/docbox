// docbox-helper: the Mac-only jobs DocBox hands to Apple's frameworks.
//   docbox-helper text   FILE.pdf              print the PDF's text layer
//   docbox-helper ocr    FILE                  read the text off an image or scanned PDF (Vision)
//   docbox-helper thumb  FILE OUT.png PIXELS   a thumbnail of any file (Quick Look)
//   docbox-helper image  FILE OUT.jpg PIXELS   the first page / the image itself, as a JPEG
//   docbox-helper render FILE OUTDIR PIXELS    every page as page-001.png... (prints the count)
//   docbox-helper trash  FILE                  move a file to the Trash
//   docbox-helper combine OUT.pdf PICTURE...   pictures -> one PDF, a page each
import AppKit
import Foundation
import PDFKit
import QuickLookThumbnailing
import UniformTypeIdentifiers
import Vision

func fail(_ s: String) -> Never {
    FileHandle.standardError.write((s + "\n").data(using: .utf8)!)
    exit(1)
}

let args = CommandLine.arguments

// combine comes first: its first file is the output, which doesn't exist yet.
if args.count >= 4 && args[1] == "combine" {
    let doc = PDFDocument()
    var n = 0
    for p in args[3...] {
        let u = URL(fileURLWithPath: p)
        let opts: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceThumbnailMaxPixelSize: 2400,
            kCGImageSourceCreateThumbnailWithTransform: true,
        ]
        guard let src = CGImageSourceCreateWithURL(u as CFURL, nil),
              let img = CGImageSourceCreateThumbnailAtIndex(src, 0, opts as CFDictionary) else { continue }
        // About 200 pixels per inch, so a phone photo of a letter is a letter-sized page.
        let ns = NSImage(cgImage: img, size: NSSize(width: CGFloat(img.width) * 0.36, height: CGFloat(img.height) * 0.36))
        if let page = PDFPage(image: ns) {
            doc.insert(page, at: n)
            n += 1
        }
    }
    if n == 0 { fail("none of those could be read as pictures") }
    if !doc.write(to: URL(fileURLWithPath: args[2])) { fail("couldn't write \(args[2])") }
    print(n)
    exit(0)
}
// warmup: read a made-up picture. macOS spends about a minute preparing text
// recognition the first time a new copy of this program uses it.
if args.count >= 2 && args[1] == "warmup" {
    let w = 1600, h = 500
    guard let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { fail("no picture") }
    ctx.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
    NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: false)
    ("Warranty for the kitchen dishwasher\nModel 4417, bought on March 3, 2026" as NSString)
        .draw(at: NSPoint(x: 60, y: 160), withAttributes: [.font: NSFont.systemFont(ofSize: 60), .foregroundColor: NSColor.black])
    guard let img = ctx.makeImage() else { fail("no picture") }
    print(ocr(img))
    exit(0)
}
guard args.count >= 3 else { fail("usage: docbox-helper text|ocr|thumb|image|render|trash FILE [OUT] [PIXELS]") }
let cmd = args[1]
let url = URL(fileURLWithPath: args[2])
let pixels = CGFloat(Double(args.count > 4 ? args[4] : "1600") ?? 1600)
guard FileManager.default.fileExists(atPath: url.path) else { fail("no such file: \(url.path)") }

let isPDF = url.pathExtension.lowercased() == "pdf"
let imageExts: Set<String> = ["jpg", "jpeg", "png", "heic", "heif", "tif", "tiff", "gif", "bmp", "webp"]
let isImage = imageExts.contains(url.pathExtension.lowercased())

func pdfPages(_ max: CGFloat) -> [CGImage] {
    guard let doc = PDFDocument(url: url) else { return [] }
    var out: [CGImage] = []
    for i in 0..<doc.pageCount {
        guard let page = doc.page(at: i) else { continue }
        let b = page.bounds(for: .mediaBox)
        let rotated = page.rotation % 180 != 0
        let (w, h) = rotated ? (b.height, b.width) : (b.width, b.height)
        let s = max / Swift.max(w, h)
        // Render at an exact pixel size, white background, rotation applied.
        let pw = Int(w * s), ph = Int(h * s)
        guard pw > 0, ph > 0,
              let ctx = CGContext(data: nil, width: pw, height: ph, bitsPerComponent: 8, bytesPerRow: 0,
                                  space: CGColorSpaceCreateDeviceRGB(),
                                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { continue }
        ctx.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: pw, height: ph))
        ctx.scaleBy(x: s, y: s)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: false)
        page.draw(with: .mediaBox, to: ctx)
        NSGraphicsContext.restoreGraphicsState()
        if let img = ctx.makeImage() { out.append(img) }
    }
    return out
}

func loadImage(_ max: CGFloat) -> CGImage? {
    guard let src = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
    let opts: [CFString: Any] = [
        kCGImageSourceCreateThumbnailFromImageAlways: true,
        kCGImageSourceThumbnailMaxPixelSize: max,
        kCGImageSourceCreateThumbnailWithTransform: true,
    ]
    return CGImageSourceCreateThumbnailAtIndex(src, 0, opts as CFDictionary)
}

func quickLook(_ max: CGFloat, thumbnailOnly: Bool) -> CGImage? {
    let req = QLThumbnailGenerator.Request(fileAt: url, size: CGSize(width: max, height: max), scale: 1.0,
                                           representationTypes: thumbnailOnly ? .thumbnail : .all)
    let sem = DispatchSemaphore(value: 0)
    var result: CGImage?
    QLThumbnailGenerator.shared.generateBestRepresentation(for: req) { rep, _ in
        result = rep?.cgImage
        sem.signal()
    }
    _ = sem.wait(timeout: .now() + 30)
    return result
}

func firstPage(_ max: CGFloat) -> CGImage? {
    if isPDF, let p = pdfPages(max).first { return p }
    if isImage, let i = loadImage(max) { return i }
    return quickLook(max, thumbnailOnly: true)
}

func write(_ img: CGImage, _ out: String, _ type: UTType, quality: Double = 0.85) {
    let outURL = URL(fileURLWithPath: out)
    guard let dest = CGImageDestinationCreateWithURL(outURL as CFURL, type.identifier as CFString, 1, nil) else { fail("can't write \(out)") }
    CGImageDestinationAddImage(dest, img, [kCGImageDestinationLossyCompressionQuality: quality] as CFDictionary)
    if !CGImageDestinationFinalize(dest) { fail("can't write \(out)") }
}

func ocr(_ img: CGImage) -> String {
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = true
    req.automaticallyDetectsLanguage = true
    let h = VNImageRequestHandler(cgImage: img, options: [:])
    try? h.perform([req])
    return (req.results ?? []).compactMap { $0.topCandidates(1).first?.string }.joined(separator: "\n")
}

/// How far (clockwise: 0, 90, 180, 270) to turn a picture so its text is
/// upright, from the direction its lines run. 0 if there's too little to tell.
func upright(_ img: CGImage) -> Int {
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.automaticallyDetectsLanguage = true
    try? VNImageRequestHandler(cgImage: img, options: [:]).perform([req])
    var votes = [0: 0.0, 90: 0.0, 180: 0.0, 270: 0.0]
    for o in req.results ?? [] {
        guard let c = o.topCandidates(1).first, c.string.count > 1 else { continue }
        let dx = (o.topRight.x - o.topLeft.x) * CGFloat(img.width), dy = (o.topRight.y - o.topLeft.y) * CGFloat(img.height)
        let quarter = Int((atan2(dy, dx) / (.pi / 2)).rounded()) * 90
        votes[(quarter % 360 + 360) % 360]! += Double(c.string.count) * Double(c.confidence)
    }
    let total = votes.values.reduce(0, +)
    guard let best = votes.max(by: { $0.value < $1.value }), total >= 12, best.value >= total * 0.6 else { return 0 }
    return best.key
}

/// Turn a PDF (every page) or picture clockwise by only marking it as turned:
/// the pages and pixels themselves aren't touched.
func turn(_ out: String, _ deg: Int) {
    let outURL = URL(fileURLWithPath: out)
    if isPDF {
        guard let doc = PDFDocument(url: url), !doc.isLocked, !doc.isEncrypted, doc.pageCount > 0 else { fail("that PDF is protected and can't be changed") }
        for i in 0..<doc.pageCount { if let p = doc.page(at: i) { p.rotation = ((p.rotation + deg) % 360 + 360) % 360 } }
        if !doc.write(to: outURL) { fail("couldn't write the turned file") }
        return
    }
    guard isImage, let src = CGImageSourceCreateWithURL(url as CFURL, nil), let type = CGImageSourceGetType(src),
          let dest = CGImageDestinationCreateWithURL(outURL as CFURL, type, 1, nil) else { fail("that kind of file can't be turned") }
    let props = CGImageSourceCopyPropertiesAtIndex(src, 0, nil) as? [CFString: Any]
    var o = props?[kCGImagePropertyOrientation] as? Int ?? 1
    let next = [1: 6, 6: 3, 3: 8, 8: 1, 2: 7, 7: 4, 4: 5, 5: 2]
    for _ in 0..<((deg / 90 % 4 + 4) % 4) { o = next[o] ?? 1 }
    var err: Unmanaged<CFError>?
    if !CGImageDestinationCopyImageSource(dest, src, [kCGImageDestinationOrientation: o] as CFDictionary, &err) { fail("that kind of picture can't be turned") }
}

switch cmd {
case "orient":
    guard let img = firstPage(2400) else { fail("couldn't open that") }
    print(upright(img))
case "turn":
    guard args.count > 4, let deg = Int(args[4]) else { fail("turn needs an output file and degrees") }
    turn(args[3], deg)
case "text":
    guard let doc = PDFDocument(url: url) else { fail("not a readable PDF") }
    var parts: [String] = []
    for i in 0..<doc.pageCount { parts.append(doc.page(at: i)?.string ?? "") }
    print(parts.joined(separator: "\n\n"))
case "ocr":
    let pages: [CGImage] = isPDF ? pdfPages(2400) : (loadImage(3000).map { [$0] } ?? [])
    if pages.isEmpty { fail("couldn't open that as an image") }
    print(pages.map(ocr).joined(separator: "\n\n"))
case "thumb":
    guard args.count > 3 else { fail("thumb needs an output file") }
    // Quick Look first (it knows Word, Pages...), then our own renderers, then the file's icon.
    guard let img = quickLook(pixels, thumbnailOnly: true) ?? firstPage(pixels) ?? quickLook(pixels, thumbnailOnly: false) else { fail("no thumbnail") }
    write(img, args[3], .png)
case "image":
    guard args.count > 3 else { fail("image needs an output file") }
    guard let img = firstPage(pixels) else { fail("couldn't render that file") }
    write(img, args[3], .jpeg)
case "render":
    guard args.count > 3 else { fail("render needs an output folder") }
    let dir = args[3]
    try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
    var pages: [CGImage] = []
    if isPDF { pages = pdfPages(pixels) }
    else if isImage, let i = loadImage(pixels) { pages = [i] }
    else if let q = quickLook(pixels, thumbnailOnly: true) { pages = [q] }
    if pages.isEmpty { fail("couldn't render that file") }
    for (i, p) in pages.enumerated() { write(p, "\(dir)/page-\(String(format: "%03d", i + 1)).png", .png) }
    print(pages.count)
case "trash":
    do { try FileManager.default.trashItem(at: url, resultingItemURL: nil) } catch { fail("couldn't move to the Trash: \(error.localizedDescription)") }
default:
    fail("unknown command \(cmd)")
}
