import { type ReactNode, useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { createCodeDetector, watchCodes } from "./codescan";
import { type PhotoUpload, toJpeg } from "./photo";
import { scale, type ScaleState } from "./scale";

/** compact < 600 (phone), medium 600-839 (tablet portrait), expanded 840-1199, large >= 1200. */
export type FormFactor = "compact" | "medium" | "expanded" | "large";

const queries: ReadonlyArray<[FormFactor, string]> = [
  ["large", "(min-width: 1200px)"],
  ["expanded", "(min-width: 840px)"],
  ["medium", "(min-width: 600px)"],
];

function current(): FormFactor {
  if (typeof window === "undefined" || !window.matchMedia) return "large";
  for (const [ff, q] of queries) if (window.matchMedia(q).matches) return ff;
  return "compact";
}

function subscribe(fn: () => void): () => void {
  if (typeof window === "undefined" || !window.matchMedia) return () => {};
  const lists = queries.map(([, q]) => window.matchMedia(q));
  for (const l of lists) l.addEventListener("change", fn);
  return () => {
    for (const l of lists) l.removeEventListener("change", fn);
  };
}

export function useFormFactor(): FormFactor {
  return useSyncExternalStore(subscribe, current, () => "large" as const);
}

/**
 * Content that exists only on paper. The app's CSS hides `[data-print-root]` on
 * screen and hides everything else in `@media print`.
 */
export function PrintPortal({ children, className }: { children: ReactNode; className?: string }) {
  return createPortal(
    <div data-print-root className={className}>
      {children}
    </div>,
    document.body,
  );
}

/** Live state of the tabs scale. Data/ DrainagePlumbing/ Drainova/ Drains/ Extractford/ PCWindows/ Portal/ Sarbast/ Trade/ YouTube/ _System/
/** Live state of the tab's scale. */
export function useScale(): ScaleState {
  return useSyncExternalStore(scale.subscribe, scale.getState, scale.getState);
}

/**
 * A live camera for taking one picture. Pass `attach` as the `ref` to a `<video autoPlay muted playsInline>`;
 * the camera is on only while `on` is true. `failed` covers no camera and a refused permission.
 */
export function useCamera(on: boolean) {
  const [video, setVideo] = useState<HTMLVideoElement | null>(null);
  const [ready, setReady] = useState(false);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!on || !video) return;
    let stream: MediaStream | null = null;
    let closed = false;
    const loaded = () => setReady(true);
    video.addEventListener("loadeddata", loaded);
    const media = navigator.mediaDevices;
    if (!media?.getUserMedia) setFailed(true);
    else
      media.getUserMedia({ video: { facingMode: "environment" }, audio: false }).then(
        (s) => {
          stream = s;
          if (closed) s.getTracks().forEach((t) => t.stop());
          else video.srcObject = s;
        },
        () => !closed && setFailed(true),
      );
    return () => {
      closed = true;
      video.removeEventListener("loadeddata", loaded);
      stream?.getTracks().forEach((t) => t.stop());
      setReady(false);
      setFailed(false);
    };
  }, [on, video]);

  const capture = useCallback(
    (name = "camera.jpg"): PhotoUpload | null =>
      video && video.videoWidth ? toJpeg(video, video.videoWidth, video.videoHeight, name) : null,
    [video],
  );

  return { attach: setVideo, video, ready, failed, capture };
}

/**
 * Read barcodes and QR codes with the camera while `on` is true. Pass `attach` as the `ref` of a
 * `<video autoPlay muted playsInline>`. `supported` is false where the browser has no `BarcodeDetector`.
 */
export function useCodeScan(on: boolean, onCode: (code: string) => void) {
  const supported = typeof globalThis !== "undefined" && "BarcodeDetector" in globalThis;
  const camera = useCamera(on && supported);
  const { video, ready } = camera;
  useEffect(() => {
    if (!on || !video || !ready) return;
    const detector = createCodeDetector();
    if (!detector) return;
    return watchCodes({ detector, source: () => (video.videoWidth ? video : null), onCode });
  }, [on, video, ready, onCode]);
  return { attach: camera.attach, ready, failed: camera.failed, supported };
}
