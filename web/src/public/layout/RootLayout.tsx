import { Outlet, useRouterState, type ErrorComponentProps } from "@tanstack/react-router";
import { useEffect, useRef, type MouseEvent, type ReactElement } from "react";

import { t } from "@/shared/i18n";
import { ROBOTS_NOINDEX_FOLLOW, pageTitle } from "@/shared/lib/seo";
import { SITE_NAME } from "@/shared/lib/site";
import { ErrorNotice, Page, PageHeading } from "@/shared/ui/basics";
import { fixed } from "@/shared/wording";

import { AppLink } from "../nav";
import { useDocumentHead } from "./useDocumentHead";

const NAV_LINK_CLASS =
  "rounded-sm px-2 py-1 text-sm font-semibold text-ink underline-offset-4 hover:underline";

const FOOTER_LINK_CLASS = "text-sm text-ink underline decoration-1 underline-offset-2";

/**
 * Page frame: skip link, banner, main region, footer with the site-wide
 * disclaimer. After each navigation focus moves to the main region so that
 * keyboard and screen-reader users start at the new page's content.
 */
export function RootLayout(): ReactElement {
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  const mainRef = useRef<HTMLElement>(null);
  const firstRender = useRef(true);

  useEffect(() => {
    if (firstRender.current) {
      firstRender.current = false;
      return;
    }
    mainRef.current?.focus({ preventScroll: true });
  }, [pathname]);

  const skipToMain = (event: MouseEvent<HTMLAnchorElement>): void => {
    event.preventDefault();
    mainRef.current?.focus();
  };

  return (
    <div className="flex min-h-screen flex-col bg-paper text-ink">
      <a
        href="#main"
        onClick={skipToMain}
        className="sr-only focus:not-sr-only focus:absolute focus:left-2 focus:top-2 focus:z-10 focus:rounded-sm focus:bg-panel focus:px-3 focus:py-2 focus:text-sm focus:font-semibold"
      >
        {t("layout.skipToContent")}
      </a>
      <header className="border-b border-line bg-panel">
        <div className="mx-auto flex w-full max-w-5xl flex-wrap items-center justify-between gap-x-6 gap-y-2 px-4 py-3">
          <AppLink
            route={{ to: "/" }}
            className="font-serif text-xl font-semibold text-ink no-underline"
          >
            {SITE_NAME}
          </AppLink>
          <nav aria-label={t("layout.mainNav")}>
            <ul className="flex flex-wrap gap-x-2 gap-y-1">
              <li>
                <AppLink route={{ to: "/" }} className={NAV_LINK_CLASS}>
                  {t("nav.search")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/methodology" }} className={NAV_LINK_CLASS}>
                  {t("nav.methodology")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/corrections" }} className={NAV_LINK_CLASS}>
                  {t("nav.corrections")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/about" }} className={NAV_LINK_CLASS}>
                  {t("nav.about")}
                </AppLink>
              </li>
            </ul>
          </nav>
        </div>
      </header>

      <main id="main" ref={mainRef} tabIndex={-1} className="flex-1">
        <Outlet />
      </main>

      <footer className="mt-12 border-t border-line bg-panel">
        <div className="mx-auto w-full max-w-5xl px-4 py-6">
          <p className="max-w-3xl text-sm text-ink">{fixed.footer}</p>
          <nav aria-label={t("layout.footerNav")} className="mt-4">
            <ul className="flex flex-wrap gap-x-5 gap-y-2">
              <li>
                <AppLink route={{ to: "/methodology" }} className={FOOTER_LINK_CLASS}>
                  {t("nav.methodology")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/corrections" }} className={FOOTER_LINK_CLASS}>
                  {t("nav.correctionsLong")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/takedown" }} className={FOOTER_LINK_CLASS}>
                  {t("nav.takedown")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/privacy" }} className={FOOTER_LINK_CLASS}>
                  {t("nav.privacy")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/dispute" }} className={FOOTER_LINK_CLASS}>
                  {t("nav.disputeStatus")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/tip/new" }} className={FOOTER_LINK_CLASS}>
                  {t("nav.tip")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/crawler" }} className={FOOTER_LINK_CLASS}>
                  {t("nav.crawler")}
                </AppLink>
              </li>
              <li>
                <AppLink route={{ to: "/about" }} className={FOOTER_LINK_CLASS}>
                  {t("nav.about")}
                </AppLink>
              </li>
            </ul>
          </nav>
          <p className="mt-4 text-xs text-muted">{t("layout.noTracking")}</p>
        </div>
      </footer>
    </div>
  );
}

/** 404 page: unknown paths and unknown, hidden or merged-away records. */
export function NotFoundPage(): ReactElement {
  useDocumentHead({
    title: pageTitle(t("notFound.title")),
    description: t("notFound.body"),
    robots: ROBOTS_NOINDEX_FOLLOW,
    canonicalPath: null,
  });
  return (
    <Page narrow>
      <PageHeading>{t("notFound.title")}</PageHeading>
      <p className="mb-4">{t("notFound.body")}</p>
      <ul className="list-disc space-y-1 pl-6">
        <li>
          <AppLink route={{ to: "/" }}>{t("notFound.searchLink")}</AppLink>
        </li>
        <li>
          <AppLink route={{ to: "/methodology" }}>{t("nav.methodology")}</AppLink>
        </li>
      </ul>
    </Page>
  );
}

/** Shown when a route component throws; offers a retry. */
export function RouteError({ error, reset }: ErrorComponentProps): ReactElement {
  useDocumentHead({
    title: pageTitle(t("routeError.title")),
    description: t("routeError.body"),
    robots: ROBOTS_NOINDEX_FOLLOW,
    canonicalPath: null,
  });
  return (
    <Page narrow>
      <PageHeading>{t("routeError.title")}</PageHeading>
      <p className="mb-4">{t("routeError.body")}</p>
      <ErrorNotice error={error} onRetry={reset} />
    </Page>
  );
}
