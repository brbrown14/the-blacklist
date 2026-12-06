/** Small helpers with no better home. */
import { useEffect, useState } from "react";

/**
 * An array field of an API payload, tolerating its absence. The API types
 * say these fields are always present; a serialiser that skips empty arrays
 * must still not crash a page.
 */
export function list<T>(value: readonly T[] | null | undefined): readonly T[] {
  return value ?? [];
}

/** `value`, delayed until it has been stable for `delayMs`. */
export function useDebouncedValue<T>(value: T, delayMs: number): T {
  const [debounced, setDebounced] = useState<T>(value);
  useEffect(() => {
    const timer = setTimeout(() => {
      setDebounced(value);
    }, delayMs);
    return () => {
      clearTimeout(timer);
    };
  }, [value, delayMs]);
  return debounced;
}

/** `snake_case` or `kebab-case` code as words, for codes the catalogue does not know. */
export function humanise(code: string): string {
  const words = code.replace(/[_-]+/g, " ").trim();
  return words.length > 0 ? words.charAt(0).toUpperCase() + words.slice(1) : code;
}

/** True when the visitor asked for reduced motion (or the query is unavailable). */
export function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return true;
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

export function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}
