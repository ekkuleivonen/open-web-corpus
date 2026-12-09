import { createHashHistory, createRootRoute, createRoute, createRouter } from "@tanstack/react-router";
import { AdminScreen } from "@/features/admin/admin-screen";
import { CrawlsScreen } from "@/features/crawls/crawls-screen";
import { PeersScreen } from "@/features/peers/peers-screen";
import { QueryScreen } from "@/features/query/query-screen";
import { Shell } from "./shell";

const rootRoute = createRootRoute({ component: Shell });

const routeTree = rootRoute.addChildren([
  createRoute({ getParentRoute: () => rootRoute, path: "/", component: QueryScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/crawls", component: CrawlsScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/peers", component: PeersScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/admin", component: AdminScreen }),
]);

export const router = createRouter({ routeTree, history: createHashHistory() });

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
