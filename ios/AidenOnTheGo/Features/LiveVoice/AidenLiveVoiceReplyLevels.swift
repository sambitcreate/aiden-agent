import Foundation

/// How loud a reply is at the moment it's heard. The computer sends a reply
/// faster than it's spoken, so the level of each stretch waits here until that
/// stretch plays.
struct AidenLiveVoiceReplyLevels {
    private struct Stretch {
        let level: Float
        var seconds: Double
    }

    private static let secondsPerStretch = Double(AidenLiveVoiceWire.chunkMs) / 1_000
    private static let bytesPerStretch = AidenLiveVoiceWire.outputSampleRate * AidenLiveVoiceWire.chunkMs / 1_000 * 2

    private var waiting: ArraySlice<Stretch> = []

    /// Measures 24 kHz mono 16-bit audio that has just been queued to play.
    mutating func append(_ pcm16: Data) {
        pcm16.withUnsafeBytes { raw in
            let end = raw.count / 2 * 2
            for start in stride(from: 0, to: end, by: Self.bytesPerStretch) {
                let bytes = min(Self.bytesPerStretch, end - start)
                var sumOfSquares: Float = 0
                for offset in stride(from: start, to: start + bytes, by: 2) {
                    let sample = Float(Int16(littleEndian: raw.loadUnaligned(fromByteOffset: offset, as: Int16.self))) / 32_768
                    sumOfSquares += sample * sample
                }
                waiting.append(Stretch(
                    level: AidenLiveVoiceAudioEngine.level(rms: (sumOfSquares / Float(bytes / 2)).squareRoot()),
                    seconds: Self.secondsPerStretch * Double(bytes) / Double(Self.bytesPerStretch)
                ))
            }
        }
    }

    /// The loudest the reply gets in its next `seconds`, which are then behind
    /// it. 0 once it has all been said.
    mutating func advance(by seconds: Double) -> Float {
        var left = seconds
        var loudest: Float = 0
        // Less than a sample is rounding, not sound.
        while left > 1e-5, let next = waiting.first {
            loudest = max(loudest, next.level)
            if next.seconds > left + 1e-5 {
                waiting[waiting.startIndex].seconds -= left
                return loudest
            }
            left -= next.seconds
            waiting.removeFirst()
        }
        return loudest
    }

    /// Nothing of the reply is left to play.
    var isEmpty: Bool { waiting.isEmpty }

    mutating func clear() { waiting = [] }
}
