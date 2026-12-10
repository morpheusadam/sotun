import { type ReactNode, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";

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
