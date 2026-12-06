import "@/shared/ui/theme.css";

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { RouterProvider } from "@tanstack/react-router";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { ProblemError } from "@/shared/api/client";
import { queryKeys } from "@/shared/api/public-queries";
import type { Band } from "@/shared/api/types";

import { router } from "./router";

/** Defaults from frontend-architecture.md, "Data layer". */
function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: 60_000,
        gcTime: 300_000,
        // One retry for GETs, none for answers that will not change (4xx).
        retry: (failureCount, error) =>
          failureCount < 1 &&
          !(error instanceof ProblemError && error.status >= 400 && error.status < 500),
      },
      mutations: { retry: 0 },
    },
  });
}

/**
 * The band HTML shell embeds the `/bands/{id}` payload as
 * `<script type="application/json" id="bb-bootstrap">`. Seeding the cache
 * from it means the first paint of a band page needs no API call.
 */
export function readBootstrap(doc: Document): Band | null {
  const element = doc.getElementById("bb-bootstrap");
  const text = element?.textContent?.trim() ?? "";
  if (text.length === 0) return null;
  try {
    const data: unknown = JSON.parse(text);
    if (typeof data !== "object" || data === null) return null;
    const record = data as Record<string, unknown>;
    if (
      typeof record.id !== "string" ||
      typeof record.name !== "string" ||
      typeof record.slug !== "string" ||
      typeof record.analysis_state !== "string"
    ) {
      return null;
    }
    return data as Band;
  } catch {
    return null;
  }
}

const queryClient = createQueryClient();
const bootstrap = readBootstrap(document);
if (bootstrap !== null) {
  queryClient.setQueryData(queryKeys.band(bootstrap.id), bootstrap);
}

const container = document.getElementById("root");
if (container !== null) {
  createRoot(container).render(
    <StrictMode>
      <QueryClientProvider client={queryClient}>
        <RouterProvider router={router} />
      </QueryClientProvider>
    </StrictMode>,
  );
}
