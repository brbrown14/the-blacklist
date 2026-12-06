import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { RouterProvider } from "@tanstack/react-router";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "./admin.css";
import { shouldRetryQuery } from "./lib/errors";
import { router } from "./router";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      // Review data must be fresh: a stale ETag only costs a 412, but stale
      // evidence costs a wrong decision.
      staleTime: 15_000,
      gcTime: 5 * 60 * 1000,
      retry: shouldRetryQuery,
      refetchOnWindowFocus: true,
    },
    mutations: { retry: false },
  },
});

const container = document.getElementById("root");
if (container === null) throw new Error("admin.html has no #root element");

createRoot(container).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>
  </StrictMode>,
);
