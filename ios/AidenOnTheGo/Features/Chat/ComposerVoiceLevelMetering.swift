import AVFoundation

/// An audio engine that also reports how loud the microphone is while its tap
/// runs, for the composer's level meter. Levels arrive on the audio thread,
/// so they go through the stream; the engine finishes it when it stops.
@MainActor
protocol ComposerVoiceLevelMetering: AnyObject {
    func meterLevels(into continuation: AsyncStream<Float>.Continuation)
}

/// The microphone's loudness as the level meter draws it: 0 for silence, 1
/// for a shout.
enum ComposerVoiceLevel {
    /// Quieter than this reads as silence.
    static let floorDecibels: Float = -50

    static func rms(_ samples: UnsafeBufferPointer<Float>) -> Float {
        guard !samples.isEmpty else { return 0 }
        var sum: Float = 0
        for sample in samples where sample.isFinite { sum += sample * sample }
        return (sum / Float(samples.count)).squareRoot()
    }

    /// `rms` on a decibel scale from `floorDecibels` (0) to full scale (1),
    /// which follows speech better than the raw amplitude does.
    static func normalized(rms: Float) -> Float {
        guard rms.isFinite, rms > 0 else { return 0 }
        let decibels = 20 * log10(rms)
        return min(1, max(0, (decibels - floorDecibels) / -floorDecibels))
    }

    /// The level of a tap's buffer: its first channel.
    static func level(of buffer: AVAudioPCMBuffer) -> Float {
        guard let channel = buffer.floatChannelData?[0] else { return 0 }
        return normalized(rms: rms(UnsafeBufferPointer(start: channel, count: Int(buffer.frameLength))))
    }
}

/// The recent levels the meter shows, oldest first.
enum ComposerVoiceLevelHistory {
    static let capacity = 12

    static func appending(_ level: Float, to levels: [Float]) -> [Float] {
        Array((levels + [level]).suffix(capacity))
    }
}
