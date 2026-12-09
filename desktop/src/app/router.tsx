import { createHashHistory, createRootRoute, createRoute, createRouter, redirect } from "@tanstack/react-router";
import { AccessRequestsScreen } from "@/features/admin/access-requests-screen";
import { MembersScreen } from "@/features/admin/members-screen";
import { NetworkRecordScreen } from "@/features/admin/network-record-screen";
import { RemovalsScreen } from "@/features/admin/removals-screen";
import { CrawlsScreen } from "@/features/crawls/crawls-screen";
import { PeersScreen } from "@/features/peers/peers-screen";
import { QueryScreen } from "@/features/query/query-screen";
import { Shell } from "./shell";

const rootRoute = createRootRoute({ component: Shell });

const routeTree = rootRoute.addChildren([
  createRoute({
    getParentRoute: () => rootRoute,
    path: "/",
    component: QueryScreen,
    staticData: { sampleData: true },
    validateSearch: (search: Record<string, unknown>): { sql?: string } =>
      typeof search.sql === "string" ? { sql: search.sql } : {},
  }),
  createRoute({ getParentRoute: () => rootRoute, path: "/crawls", component: CrawlsScreen, staticData: { sampleData: true } }),
  createRoute({ getParentRoute: () => rootRoute, path: "/peers", component: PeersScreen, staticData: { sampleData: true } }),
  createRoute({
    getParentRoute: () => rootRoute,
    path: "/admin",
    beforeLoad: () => {
      throw redirect({ to: "/admin/requests" });
    },
  }),
  createRoute({ getParentRoute: () => rootRoute, path: "/admin/requests", component: AccessRequestsScreen, staticData: { sampleData: true } }),
  createRoute({ getParentRoute: () => rootRoute, path: "/admin/removals", component: RemovalsScreen, staticData: { sampleData: true } }),
  createRoute({ getParentRoute: () => rootRoute, path: "/admin/members", component: MembersScreen, staticData: { sampleData: true } }),
  createRoute({ getParentRoute: () => rootRoute, path: "/admin/record", component: NetworkRecordScreen, staticData: { sampleData: true } }),
]);

export const router = createRouter({ routeTree, history: createHashHistory() });

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
  interface StaticDataRouteOption {
    sampleData?: boolean;
  }
}
