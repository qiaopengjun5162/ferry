// 把一张图片里的文字读出来，供 Ferry 解析成绩单。
//
// 用 macOS 自带的 Vision 框架：不联网、不上传图片、不用 API Key。
// 输出每行「y 坐标 \t x 坐标 \t 文字」，坐标是 0~1 的相对值（原点在左下），
// 上游据此把同一行的「标签」和「数值」拼起来。
//
// 用法：ocr <图片路径>

import Foundation
import Vision
import AppKit
import ImageIO

guard CommandLine.arguments.count > 1 else {
    FileHandle.standardError.write("用法: ocr <图片路径>\n".data(using: .utf8)!)
    exit(2)
}

let path = CommandLine.arguments[1]

// 用 ImageIO 直接读像素，顺便把手机拍照的旋转信息带进来。
// 走 NSImage 会丢掉 EXIF 方向，竖着拍的成绩单就会识别成横的。
let url = URL(fileURLWithPath: path)
guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
      let cgImage = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
    FileHandle.standardError.write("读不了这张图片：\(path)\n".data(using: .utf8)!)
    exit(3)
}
let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
let rawOrientation = props?[kCGImagePropertyOrientation] as? UInt32 ?? 1
let orientation = CGImagePropertyOrientation(rawValue: rawOrientation) ?? .up

let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
// 中文优先，英文兜底：成绩单里既有「净计时成绩」也有 "42.195km"
request.recognitionLanguages = ["zh-Hans", "en-US"]
request.usesLanguageCorrection = true

let handler = VNImageRequestHandler(cgImage: cgImage, orientation: orientation, options: [:])
do {
    try handler.perform([request])
    for observation in (request.results ?? []) {
        guard let candidate = observation.topCandidates(1).first else { continue }
        let box = observation.boundingBox
        let line = String(format: "%.4f\t%.4f\t%@", box.minY, box.minX, candidate.string)
        print(line)
    }
} catch {
    FileHandle.standardError.write("识别失败: \(error)\n".data(using: .utf8)!)
    exit(4)
}
