/**
 * The console's route tree (code-based; screens in routes/ are lazy-loaded).
 *
 * The console is served as `/admin.html` on the admin host, so routes live in
 * the URL hash (`/admin.html#/queue`): no server-side fallback is needed and
 * `/auth/*` (the identity provider) is never shadowed.
 *
 * Route components here are thin: they read params and search from the router
 * and pass them to the screens as plain props.
 */
import { useQuery } from "@tanstack/react-query";
import {
  createHashHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Navigate,
  Outlet,
  useNavigate,
} from "@tanstack/react-router";
import { lazy, Suspense, useEffect, type ReactElement } from "react";

import { getMe } from "./api/endpoints";
import { keys } from "./api/keys";
import { isProblemError } from "./api/problem";
import { sessionStore } from "./api/session";
import type { Me } from "./api/types";
import { Layout } from "./components/Layout";
import { SessionDialog } from "./components/SessionDialog";
import { ErrorNotice, Loading } from "./components/ui";
import { landsOnResults } from "./lib/landing";
import { MeProvider, useDashboard } from "./lib/me";
import { parseResultsSearch, type ResultsSearch } from "./lib/resultsMap";
import {
  parseAuditSearch,
  parseDisputesSearch,
  parseDocumentSearch,
  parseQueueSearch,
  type AuditSearch,
  type DisputesSearch,
  type DocumentSearch,
  type QueueSearch,
} from "./lib/search";
import { LoginScreen } from "./routes/login";

const DashboardScreen = lazy(() =>
  import("./routes/dashboard").then((m) => ({ default: m.DashboardScreen })),
);
const QueueScreen = lazy(() => import("./routes/queue").then((m) => ({ default: m.QueueScreen })));
const ReviewWorkspace = lazy(() =>
  import("./routes/review").then((m) => ({ default: m.ReviewWorkspace })),
);
const EntityScreen = lazy(() =>
  import("./routes/entity").then((m) => ({ default: m.EntityScreen })),
);
const MergeQueueScreen = lazy(() =>
  import("./routes/merges").then((m) => ({ default: m.MergeQueueScreen })),
);
const MergeCompareScreen = lazy(() =>
  import("./routes/merges").then((m) => ({ default: m.MergeCompareScreen })),
);
const DisputesScreen = lazy(() =>
  import("./routes/disputes").then((m) => ({ default: m.DisputesScreen })),
);
const DisputeDetailScreen = lazy(() =>
  import("./routes/disputes").then((m) => ({ default: m.DisputeDetailScreen })),
);
const TipsScreen = lazy(() => import("./routes/tips").then((m) => ({ default: m.TipsScreen })));
const DocumentScreen = lazy(() =>
  import("./routes/document").then((m) => ({ default: m.DocumentScreen })),
);
const LexiconScreen = lazy(() =>
  import("./routes/lexicon").then((m) => ({ default: m.LexiconScreen })),
);
const SourcesScreen = lazy(() =>
  import("./routes/sources").then((m) => ({ default: m.SourcesScreen })),
);
const StaffScreen = lazy(() => import("./routes/staff").then((m) => ({ default: m.StaffScreen })));
const AuditScreen = lazy(() => import("./routes/audit").then((m) => ({ default: m.AuditScreen })));
const JobsScreen = lazy(() => import("./routes/jobs").then((m) => ({ default: m.JobsScreen })));
const ResultsScreen = lazy(() =>
  import("./routes/results").then((m) => ({ default: m.ResultsScreen })),
);
const SpotChecksScreen = lazy(() =>
  import("./routes/spotChecks").then((m) => ({ default: m.SpotChecksScreen })),
);
const ModelsScreen = lazy(() =>
  import("./routes/models").then((m) => ({ default: m.ModelsScreen })),
);
const ModelDetailScreen = lazy(() =>
  import("./routes/models").then((m) => ({ default: m.ModelDetailScreen })),
);
const UploadScreen = lazy(() =>
  import("./routes/upload").then((m) => ({ default: m.UploadScreen })),
);

// ── root: session gate and shell ───────────────────────────────────────────

async function loadMe(): Promise<Me> {
  const me = await getMe();
  // Every non-GET request needs this token in `X-BB-CSRF`.
  sessionStore.setCsrfToken(me.csrf_token);
  return me;
}

function RootComponent(): ReactElement {
  const me = useQuery({
    queryKey: keys.me,
    queryFn: loadMe,
    retry: false,
    staleTime: 5 * 60 * 1000,
  });

  if (me.isPending) return <Loading label="Checking your session" />;
  if (me.isError) {
    if (isProblemError(me.error) && me.error.status === 401) return <LoginScreen />;
    if (isProblemError(me.error) && me.error.status === 403) {
      return (
        <div className="mx-auto mt-24 max-w-xl">
          <ErrorNotice error={me.error} />
          <p className="mt-3">
            Your account is signed in at the identity provider but is not an active staff user of
            this console. An admin can add it on the Staff screen.
          </p>
        </div>
      );
    }
    return (
      <div className="mx-auto mt-24 max-w-xl">
        <ErrorNotice
          error={me.error}
          onRetry={() => {
            void me.refetch();
          }}
        />
      </div>
    );
  }

  return (
    <MeProvider me={me.data}>
      <Layout>
        <Suspense fallback={<Loading />}>
          <Outlet />
        </Suspense>
      </Layout>
      <SessionDialog />
    </MeProvider>
  );
}

const rootRoute = createRootRoute({
  component: RootComponent,
  notFoundComponent: NotFound,
});

function NotFound(): ReactElement {
  return (
    <div>
      <h1 className="text-xl font-semibold">Not found</h1>
      <p className="mt-2">This console has no screen at this address.</p>
    </div>
  );
}

// ── routes ─────────────────────────────────────────────────────────────────

/** First arrival at `/` in review-after mode goes to the results map (screen 15). */
const landing = { entryPath: "", done: false };

function DashboardRoute(): ReactElement {
  const dashboard = useDashboard();
  const mode = dashboard.data?.review_mode;
  const settled = mode !== undefined || dashboard.isError;
  const pending = landing.entryPath === "/" && !landing.done;

  useEffect(() => {
    if (settled) landing.done = true;
  }, [settled]);

  if (pending && !settled) return <Loading />;
  if (pending && landsOnResults(mode, "/", false)) return <Navigate to="/results" replace />;
  return <DashboardScreen />;
}

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  component: DashboardRoute,
});

function QueueRoute(): ReactElement {
  const search = queueRoute.useSearch();
  const navigate = useNavigate();
  return (
    <QueueScreen
      search={search}
      onSearchChange={(next: QueueSearch) => {
        void navigate({ to: "/queue", search: next, replace: true });
      }}
    />
  );
}

const queueRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/queue",
  validateSearch: (raw: Record<string, unknown>): QueueSearch => parseQueueSearch(raw),
  component: QueueRoute,
});

function ReviewRoute(): ReactElement {
  const { entityId } = reviewRoute.useParams();
  // Keyed by entity so all workspace state resets when moving to another band.
  return <ReviewWorkspace key={entityId} entityId={entityId} />;
}

// No search parameters: the API has no "what if" bundle for a candidate model.
const reviewRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/review/$entityId",
  component: ReviewRoute,
});

function EntityRoute(): ReactElement {
  const { id } = entityRoute.useParams();
  return <EntityScreen key={id} entityId={id} />;
}

const entityRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/entities/$id",
  component: EntityRoute,
});

function MergesRoute(): ReactElement {
  return <MergeQueueScreen />;
}

const mergesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/merges",
  component: MergesRoute,
});

function MergeCompareRoute(): ReactElement {
  const { id } = mergeCompareRoute.useParams();
  return <MergeCompareScreen key={id} candidateId={id} />;
}

const mergeCompareRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/merges/$id",
  component: MergeCompareRoute,
});

function DisputesRoute(): ReactElement {
  const search = disputesRoute.useSearch();
  const navigate = useNavigate();
  return (
    <DisputesScreen
      search={search}
      onSearchChange={(next: DisputesSearch) => {
        void navigate({ to: "/disputes", search: next, replace: true });
      }}
    />
  );
}

const disputesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/disputes",
  validateSearch: (raw: Record<string, unknown>): DisputesSearch => parseDisputesSearch(raw),
  component: DisputesRoute,
});

function DisputeDetailRoute(): ReactElement {
  const { id } = disputeDetailRoute.useParams();
  return <DisputeDetailScreen key={id} disputeId={id} />;
}

const disputeDetailRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/disputes/$id",
  component: DisputeDetailRoute,
});

function TipsRoute(): ReactElement {
  return <TipsScreen />;
}

const tipsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/tips",
  component: TipsRoute,
});

function DocumentRoute(): ReactElement {
  const { id } = documentRoute.useParams();
  const search = documentRoute.useSearch();
  const navigate = useNavigate();
  return (
    <DocumentScreen
      key={id}
      docId={id}
      search={search}
      onSearchChange={(next: DocumentSearch) => {
        void navigate({ to: "/documents/$id", params: { id }, search: next, replace: true });
      }}
    />
  );
}

const documentRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/documents/$id",
  validateSearch: (raw: Record<string, unknown>): DocumentSearch => parseDocumentSearch(raw),
  component: DocumentRoute,
});

function LexiconRoute(): ReactElement {
  return <LexiconScreen />;
}

const lexiconRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/lexicon",
  component: LexiconRoute,
});

function SourcesRoute(): ReactElement {
  return <SourcesScreen />;
}

const sourcesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/sources",
  component: SourcesRoute,
});

function StaffRoute(): ReactElement {
  return <StaffScreen />;
}

const staffRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/staff",
  component: StaffRoute,
});

function AuditRoute(): ReactElement {
  const search = auditRoute.useSearch();
  const navigate = useNavigate();
  return (
    <AuditScreen
      search={search}
      onSearchChange={(next: AuditSearch) => {
        void navigate({ to: "/audit", search: next, replace: true });
      }}
    />
  );
}

const auditRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/audit",
  validateSearch: (raw: Record<string, unknown>): AuditSearch => parseAuditSearch(raw),
  component: AuditRoute,
});

function JobsRoute(): ReactElement {
  return <JobsScreen />;
}

const jobsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/jobs",
  component: JobsRoute,
});

function ResultsRoute(): ReactElement {
  const search = resultsRoute.useSearch();
  const navigate = useNavigate();
  return (
    <ResultsScreen
      search={search}
      onSearchChange={(next: ResultsSearch) => {
        void navigate({ to: "/results", search: next, replace: true });
      }}
    />
  );
}

const resultsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/results",
  validateSearch: (raw: Record<string, unknown>): ResultsSearch => parseResultsSearch(raw),
  component: ResultsRoute,
});

function SpotChecksRoute(): ReactElement {
  return <SpotChecksScreen />;
}

const spotChecksRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/spot-checks",
  component: SpotChecksRoute,
});

function ModelsRoute(): ReactElement {
  return <ModelsScreen />;
}

const modelsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/models",
  component: ModelsRoute,
});

function ModelDetailRoute(): ReactElement {
  const { version } = modelDetailRoute.useParams();
  return <ModelDetailScreen key={version} version={version} />;
}

const modelDetailRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/models/$version",
  component: ModelDetailRoute,
});

function UploadRoute(): ReactElement {
  return <UploadScreen />;
}

const uploadRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/upload",
  component: UploadRoute,
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  queueRoute,
  reviewRoute,
  entityRoute,
  mergesRoute,
  mergeCompareRoute,
  disputesRoute,
  disputeDetailRoute,
  tipsRoute,
  documentRoute,
  lexiconRoute,
  sourcesRoute,
  staffRoute,
  auditRoute,
  jobsRoute,
  resultsRoute,
  spotChecksRoute,
  modelsRoute,
  modelDetailRoute,
  uploadRoute,
]);

export const router = createRouter({
  routeTree,
  history: createHashHistory(),
});

landing.entryPath = router.state.location.pathname;

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
