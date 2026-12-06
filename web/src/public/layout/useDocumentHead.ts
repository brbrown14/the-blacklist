import { useEffect } from "react";

import { applyHead, type HeadSpec } from "@/shared/lib/seo";

/**
 * Keeps `<title>`, description, robots, canonical and structured data in
 * step with the page being shown. Pass null while the page has nothing to
 * say yet (loading): the previous head (or the server shell's) stays.
 */
export function useDocumentHead(head: HeadSpec | null): void {
  const serialised = head === null ? null : JSON.stringify(head);
  useEffect(() => {
    if (serialised === null) return;
    const parsed = JSON.parse(serialised) as HeadSpec;
    applyHead(document, parsed, window.location.origin);
  }, [serialised]);
}
