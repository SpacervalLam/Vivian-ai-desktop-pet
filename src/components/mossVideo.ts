export type ScreenPixels = { serial: number; image: ImageData };

export function pixels(data: ArrayBuffer): ScreenPixels {
  const header = new DataView(data);
  const width = header.getUint32(0, true);
  const height = header.getUint32(4, true);
  const serial = header.getUint32(8, true);
  return { serial, image: new ImageData(new Uint8ClampedArray(data, 12), width, height) };
}

// Each capture can stand alone. Never keep an encoder or queued frames after stop.
export async function encodeVp8({ image }: ScreenPixels, framerate = 2, bitrate = 1_000_000): Promise<string> {
  const { width, height } = image;
  let output: Uint8Array | undefined;
  let failed: DOMException | undefined;
  const encoder = new VideoEncoder({
    error: e => { failed = e; },
    output: chunk => {
      if (chunk.type !== 'key') return;
      const bytes = new Uint8Array(chunk.byteLength);
      chunk.copyTo(bytes);
      output = bytes;
    },
  });
  try {
    encoder.configure({ codec: 'vp8', width, height, bitrate, framerate, latencyMode: 'realtime' });
    const frame = new VideoFrame(image.data, {
      format: 'RGBA', codedWidth: width, codedHeight: height, timestamp: Math.round(performance.now() * 1000),
    });
    try { encoder.encode(frame, { keyFrame: true }); } finally { frame.close(); }
    await encoder.flush();
    if (!output) throw failed ?? new Error('VP8 encoding failed');
    // Base64 is local to the Tauri JSON command. The socket sends raw VP8.
    let binary = '';
    for (let i = 0; i < output.length; i += 16384) {
      binary += String.fromCharCode(...output.subarray(i, i + 16384));
    }
    return btoa(binary);
  } finally {
    if (encoder.state !== 'closed') encoder.close();
  }
}
