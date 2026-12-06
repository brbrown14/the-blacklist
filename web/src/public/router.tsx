/**
 * Route tree of the public site (code-based). Every page is its own lazily
 * loaded chunk. Paths here must match `AppRoute` in `nav.tsx`.
 *
 * The router is deliberately NOT registered with
 * `declare module "@tanstack/react-router" { interface Register … }`: the
 * admin console has its own router in the same TypeScript program, and two
 * registrations would clash. See `nav.tsx`.
 */
import {
  createRootRoute,
  createRoute,
  createRouter,
  lazyRouteComponent,
} from "@tanstack/react-router";

import { Loading, Page } from "@/shared/ui/basics";

import { NotFoundPage, RootLayout, RouteError } from "./layout/RootLayout";
import {
  parseBandSearch,
  parseDisputeNewSearch,
  parseSearchPageSearch,
  parseSourceSearch,
  parseTipNewSearch,
} from "./nav";

function PendingPage() {
  return (
    <Page>
      <Loading />
    </Page>
  );
}

const rootRoute = createRootRoute({
  component: RootLayout,
  notFoundComponent: NotFoundPage,
});

const getParentRoute = () => rootRoute;

const indexRoute = createRoute({
  getParentRoute,
  path: "/",
  component: lazyRouteComponent(() => import("./routes/index"), "HomePage"),
});

const searchRoute = createRoute({
  getParentRoute,
  path: "/search",
  validateSearch: parseSearchPageSearch,
  component: lazyRouteComponent(() => import("./routes/search"), "SearchPage"),
});

const bandRoute = createRoute({
  getParentRoute,
  path: "/band/$id/$slug",
  validateSearch: parseBandSearch,
  component: lazyRouteComponent(() => import("./routes/band.$id.$slug"), "BandPage"),
});

const bandNoSlugRoute = createRoute({
  getParentRoute,
  path: "/band/$id",
  validateSearch: parseBandSearch,
  component: lazyRouteComponent(() => import("./routes/band.$id.$slug"), "BandPage"),
});

const sourceRoute = createRoute({
  getParentRoute,
  path: "/source/$docId",
  validateSearch: parseSourceSearch,
  component: lazyRouteComponent(() => import("./routes/source.$docId"), "SourcePage"),
});

const methodologyRoute = createRoute({
  getParentRoute,
  path: "/methodology",
  component: lazyRouteComponent(() => import("./routes/methodology"), "MethodologyPage"),
});

const disputeLookupRoute = createRoute({
  getParentRoute,
  path: "/dispute",
  component: lazyRouteComponent(() => import("./routes/dispute.$ref"), "DisputeLookupPage"),
});

const disputeNewRoute = createRoute({
  getParentRoute,
  path: "/dispute/new",
  validateSearch: parseDisputeNewSearch,
  component: lazyRouteComponent(() => import("./routes/dispute.new"), "DisputeNewPage"),
});

const disputeStatusRoute = createRoute({
  getParentRoute,
  path: "/dispute/$ref",
  component: lazyRouteComponent(() => import("./routes/dispute.$ref"), "DisputeStatusPage"),
});

const tipNewRoute = createRoute({
  getParentRoute,
  path: "/tip/new",
  validateSearch: parseTipNewSearch,
  component: lazyRouteComponent(() => import("./routes/tip.new"), "TipNewPage"),
});

const aboutRoute = createRoute({
  getParentRoute,
  path: "/about",
  component: lazyRouteComponent(() => import("./routes/policies"), "AboutPage"),
});

const privacyRoute = createRoute({
  getParentRoute,
  path: "/privacy",
  component: lazyRouteComponent(() => import("./routes/policies"), "PrivacyPage"),
});

const correctionsRoute = createRoute({
  getParentRoute,
  path: "/corrections",
  component: lazyRouteComponent(() => import("./routes/policies"), "CorrectionsPage"),
});

const takedownRoute = createRoute({
  getParentRoute,
  path: "/takedown",
  component: lazyRouteComponent(() => import("./routes/policies"), "TakedownPage"),
});

const crawlerRoute = createRoute({
  getParentRoute,
  path: "/crawler",
  component: lazyRouteComponent(() => import("./routes/policies"), "CrawlerPage"),
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  searchRoute,
  bandRoute,
  bandNoSlugRoute,
  sourceRoute,
  methodologyRoute,
  disputeLookupRoute,
  disputeNewRoute,
  disputeStatusRoute,
  tipNewRoute,
  aboutRoute,
  privacyRoute,
  correctionsRoute,
  takedownRoute,
  crawlerRoute,
]);

export const router = createRouter({
  routeTree,
  defaultPreload: "intent",
  defaultPendingComponent: PendingPage,
  defaultErrorComponent: RouteError,
  defaultNotFoundComponent: NotFoundPage,
  // UNVERIFIED: `scrollRestoration` as a router option (TanStack Router ≥ 1.98).
  scrollRestoration: true,
});
