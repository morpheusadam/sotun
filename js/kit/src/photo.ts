/** A picture ready to send to a `file` field: base64 without the `data:` prefix. */
export interface PhotoUpload {
  name: string;
  content_type: string;
  data_base64: string;
}

/** The largest size with the same shape whose longer side is at most `max`; never enlarges. */
export function fitSize(width: number, height: number, max: number): { width: number; height: number } {
  const k = Math.min(1, max / Math.max(width, height, 1));
  return { width: Math.max(1, Math.round(width * k)), height: Math.max(1, Math.round(height * k)) };
}

export function splitDataUrl(url: string): Omit<PhotoUpload, "name"> | null {
  const m = /^data:([^;,]+);base64,(.+)$/s.exec(url);
  return m ? { content_type: m[1]!, data_base64: m[2]! } : null;
}

/** Draw an image, video frame or bitmap to a JPEG no larger than `max` pixels. */
export function toJpeg(
  source: CanvasImageSource,
  width: number,
  height: number,
  name: string,
  max = 1280,
): PhotoUpload {
  const size = fitSize(width, height, max);
  const canvas = document.createElement("canvas");
  canvas.width = size.width;
  canvas.height = size.height;
  const draw = canvas.getContext("2d");
  if (!draw) throw new Error("no canvas");
  // JPEG has no transparency: paint white under the picture.
  draw.fillStyle = "white";
  draw.fillRect(0, 0, size.width, size.height);
  draw.drawImage(source, 0, 0, size.width, size.height);
  const parts = splitDataUrl(canvas.toDataURL("image/jpeg", 0.85));
  if (!parts) throw new Error("no picture");
  return { name, ...parts };
}

/** A picked image file, shrunk and re-encoded in the browser (this also drops camera metadata). */
export async function readPhoto(file: Blob & { name?: string }, max = 1280): Promise<PhotoUpload> {
  const bitmap = await createImageBitmap(file);
  try {
    const name = `${(file.name ?? "photo").replace(/\.[^.]*$/, "")}.jpg`;
    return toJpeg(bitmap, bitmap.width, bitmap.height, name, max);
  } finally {
    bitmap.close();
  }
}
