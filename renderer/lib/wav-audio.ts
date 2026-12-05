export function encodeMonoPcm16Wav(samples: Float32Array, sampleRate: number): Uint8Array {
  const dataBytes = samples.length * 2;
  const bytes = new Uint8Array(44 + dataBytes);
  const view = new DataView(bytes.buffer);
  const ascii = (offset: number, value: string) => {
    for (let index = 0; index < value.length; index += 1) {
      bytes[offset + index] = value.charCodeAt(index);
    }
  };
  ascii(0, "RIFF");
  view.setUint32(4, 36 + dataBytes, true);
  ascii(8, "WAVE");
  ascii(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  ascii(36, "data");
  view.setUint32(40, dataBytes, true);
  for (let index = 0; index < samples.length; index += 1) {
    const clamped = Math.max(-1, Math.min(1, samples[index]));
    view.setInt16(
      44 + index * 2,
      clamped < 0 ? Math.round(clamped * 0x8000) : Math.round(clamped * 0x7fff),
      true,
    );
  }
  return bytes;
}

/** WAV around samples already in PCM16 (the on-device recorder's output); no float round trip. */
export function encodeMonoInt16Wav(
  samples: Int16Array,
  sampleRate: number,
): Uint8Array<ArrayBuffer> {
  const bytes = new Uint8Array(44 + samples.length * 2);
  const view = new DataView(bytes.buffer);
  const header = encodeMonoPcm16Wav(new Float32Array(0), sampleRate);
  bytes.set(header.subarray(0, 44));
  view.setUint32(4, 36 + samples.length * 2, true);
  view.setUint32(40, samples.length * 2, true);
  if (LITTLE_ENDIAN) {
    // WAV is little-endian like the host: one copy, so a 30-minute recording is cheap.
    bytes.set(new Uint8Array(samples.buffer, samples.byteOffset, samples.byteLength), 44);
    return bytes;
  }
  for (let index = 0; index < samples.length; index += 1) {
    view.setInt16(44 + index * 2, samples[index], true);
  }
  return bytes;
}

const LITTLE_ENDIAN = new Uint8Array(Uint16Array.of(1).buffer)[0] === 1;
