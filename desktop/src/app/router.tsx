import { createHashHistory, createRootRoute, createRoute, createRouter, redirect } from "@tanstack/react-router";
import { CrawlsScreen } from "@/features/crawls/crawls-screen";
import { NetworkScreen } from "@/features/network/network-screen";
import { LogsScreen } from "@/features/logs/logs-screen";
import { PeerScreen } from "@/features/peer/peer-screen";
import { QueryScreen } from "@/features/query/query-screen";
import { ViewsScreen } from "@/features/views/views-screen";
import { Shell } from "./shell";

const rootRoute = createRootRoute({ component: Shell });

const routeTree = rootRoute.addChildren([
  createRoute({
    getParentRoute: () => rootRoute,
    path: "/",
    beforeLoad: () => {
      throw redirect({ to: "/browse" });
    },
  }),
  createRoute({ getParentRoute: () => rootRoute, path: "/browse" }),
  createRoute({ getParentRoute: () => rootRoute, path: "/sql", component: QueryScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/agent" }),
  createRoute({ getParentRoute: () => rootRoute, path: "/crawls", component: CrawlsScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/peer", component: PeerScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/logs", component: LogsScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/network", component: NetworkScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/views", component: ViewsScreen }),
]);

export const router = createRouter({ routeTree, history: createHashHistory() });

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
