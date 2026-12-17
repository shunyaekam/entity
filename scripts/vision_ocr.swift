import Foundation
import Vision
import ImageIO
import PDFKit
import CoreGraphics

// entity-vision-ocr: Fast native macOS Vision ANE OCR for images & scanned PDFs.
// Reads file paths from CLI args or --stdin (one path per line), writes JSONL to stdout.

struct PageOCR: Encodable {
    let page: Int
    let text: String
}

struct FileOCR: Encodable {
    let path: String
    let kind: String
    let total_pages: Int
    let pages: [PageOCR]
    let error: String?
}

func recognizeCGImage(_ cgImage: CGImage) -> String {
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    request.usesLanguageCorrection = true
    request.recognitionLanguages = ["en-US"]
    let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
    do {
        try handler.perform([request])
    } catch {
        return ""
    }
    guard let obs = request.results else { return "" }
    var lines: [String] = []
    lines.reserveCapacity(obs.count)
    for item in obs {
        if let top = item.topCandidates(1).first {
            let s = top.string.trimmingCharacters(in: .whitespacesAndNewlines)
            if !s.isEmpty {
                lines.append(s)
            }
        }
    }
    return lines.joined(separator: "\n")
}

func ocrImage(path: String) -> FileOCR {
    let url = URL(fileURLWithPath: path)
    guard let src = CGImageSourceCreateWithURL(url as CFURL, nil),
          let cgImg = CGImageSourceCreateImageAtIndex(src, 0, nil) else {
        return FileOCR(path: path, kind: "image", total_pages: 0, pages: [], error: "decode_failed")
    }
    let txt = recognizeCGImage(cgImg)
    let pages = txt.isEmpty ? [] : [PageOCR(page: 1, text: txt)]
    return FileOCR(path: path, kind: "image", total_pages: 1, pages: pages, error: nil)
}

func renderPDFPage(_ page: PDFPage, scale: CGFloat = 2.0) -> CGImage? {
    let bounds = page.bounds(for: .mediaBox)
    if bounds.width <= 0 || bounds.height <= 0 { return nil }
    // Cap max dimension at 2400px to keep ANE fast and RAM low
    let maxDim: CGFloat = 2400.0
    let effScale = min(scale, maxDim / max(bounds.width, bounds.height))
    let width = max(1, Int(bounds.width * effScale))
    let height = max(1, Int(bounds.height * effScale))
    let cs = CGColorSpaceCreateDeviceRGB()
    guard let ctx = CGContext(
        data: nil,
        width: width,
        height: height,
        bitsPerComponent: 8,
        bytesPerRow: 0,
        space: cs,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
    ) else { return nil }
    ctx.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
    ctx.scaleBy(x: effScale, y: effScale)
    page.draw(with: .mediaBox, to: ctx)
    return ctx.makeImage()
}

func ocrPDF(path: String, maxPages: Int) -> FileOCR {
    let url = URL(fileURLWithPath: path)
    guard let doc = PDFDocument(url: url) else {
        return FileOCR(path: path, kind: "pdf", total_pages: 0, pages: [], error: "pdf_open_failed")
    }
    let total = doc.pageCount
    let limit = min(total, maxPages)
    var results: [PageOCR] = []
    for i in 0..<limit {
        autoreleasepool {
            guard let page = doc.page(at: i),
                  let cgImg = renderPDFPage(page, scale: 2.0) else { return }
            let txt = recognizeCGImage(cgImg)
            if !txt.isEmpty {
                results.append(PageOCR(page: i + 1, text: txt))
            }
        }
    }
    return FileOCR(path: path, kind: "pdf", total_pages: total, pages: results, error: nil)
}

// Parse args
var maxPages = 20
var workers = 4
var useStdin = false
var paths: [String] = []
var idx = 1
let argv = CommandLine.arguments
while idx < argv.count {
    let a = argv[idx]
    if a == "--max-pages", idx + 1 < argv.count {
        maxPages = Int(argv[idx + 1]) ?? 20
        idx += 2
    } else if a == "--workers", idx + 1 < argv.count {
        workers = max(1, min(8, Int(argv[idx + 1]) ?? 4))
        idx += 2
    } else if a == "--stdin" {
        useStdin = true
        idx += 1
    } else {
        paths.append(a)
        idx += 1
    }
}

if useStdin {
    while let line = readLine() {
        let p = line.trimmingCharacters(in: .whitespacesAndNewlines)
        if !p.isEmpty { paths.append(p) }
    }
}

let encoder = JSONEncoder()
let outLock = NSLock()
let sem = DispatchSemaphore(value: workers)
let group = DispatchGroup()
let queue = DispatchQueue(label: "entity.ocr", attributes: .concurrent)

for p in paths {
    sem.wait()
    group.enter()
    queue.async {
        defer {
            sem.signal()
            group.leave()
        }
        autoreleasepool {
            let res: FileOCR
            if p.lowercased().hasSuffix(".pdf") {
                res = ocrPDF(path: p, maxPages: maxPages)
            } else {
                res = ocrImage(path: p)
            }
            outLock.lock()
            if let data = try? encoder.encode(res),
               let s = String(data: data, encoding: .utf8) {
                FileHandle.standardOutput.write((s + "\n").data(using: .utf8)!)
            }
            outLock.unlock()
        }
    }
}
group.wait()
