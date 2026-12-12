import { createHashHistory, createRootRoute, createRoute, createRouter } from "@tanstack/react-router";
import { CrawlsScreen } from "@/features/crawls/crawls-screen";
import { DiaryScreen } from "@/features/diary/diary-screen";
import { PeerScreen } from "@/features/peer/peer-screen";
import { QueryScreen } from "@/features/query/query-screen";
import { Shell } from "./shell";

const rootRoute = createRootRoute({ component: Shell });

const routeTree = rootRoute.addChildren([
  createRoute({ getParentRoute: () => rootRoute, path: "/", component: QueryScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/diary", component: DiaryScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/crawls", component: CrawlsScreen }),
  createRoute({ getParentRoute: () => rootRoute, path: "/peer", component: PeerScreen }),
]);

export const router = createRouter({ routeTree, history: createHashHistory() });

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
