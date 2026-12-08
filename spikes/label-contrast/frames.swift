// SPDX-License-Identifier: GPL-3.0-or-later
// Writes N evenly spaced frames of a video as PNGs, at most 2560 × 1440:
//
//   swift frames.swift VIDEO OUT_DIR [N]   (default 6)
//
// OUT_DIR/video-0.png and on.
import AVFoundation
import AppKit
let args = CommandLine.arguments
let url = URL(fileURLWithPath: args[1])
let out = args[2]
let n = Int(args[3]) ?? 6
let asset = AVURLAsset(url: url)
let gen = AVAssetImageGenerator(asset: asset)
gen.appliesPreferredTrackTransform = true
gen.requestedTimeToleranceBefore = .zero
gen.requestedTimeToleranceAfter = .zero
gen.maximumSize = CGSize(width: 2560, height: 1440)
let dur = CMTimeGetSeconds(asset.duration)
for i in 0..<n {
    let t = CMTime(seconds: dur * (Double(i) + 0.5) / Double(n), preferredTimescale: 600)
    do {
        let cg = try gen.copyCGImage(at: t, actualTime: nil)
        let rep = NSBitmapImageRep(cgImage: cg)
        let data = rep.representation(using: .png, properties: [:])!
        try data.write(to: URL(fileURLWithPath: "\(out)/video-\(i).png"))
        print("frame \(i) at \(Int(CMTimeGetSeconds(t))) s: \(cg.width)x\(cg.height)")
    } catch { print("frame \(i): \(error)") }
}
