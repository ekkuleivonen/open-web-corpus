import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useOptionalResearch } from "@/app/research";
import { canBrowseReload } from "@/app/research-state";
import type { Scope } from "@/lib/control";
import { useMenuEvents } from "@/lib/native";
import { destinationFor } from "./navigation";
import { openNewCrawl } from "./session";

export function MenuCommands({ scope }: { scope: Scope }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const research = useOptionalResearch();

  useMenuEvents((id) => {
    if (id === "refresh") {
      if (
        research &&
        research.operationalView === null &&
        research.active.view === "browse" &&
        canBrowseReload(research.active.browse)
      ) {
        research.reloadBrowse(research.active.id);
        return;
      }
      void queryClient.invalidateQueries({ predicate: (query) => !query.meta?.skipRefresh });
      return;
    }
    if (id === "new-crawl") {
      openNewCrawl(scope);
      return;
    }
    if (id === "close-research" && research) {
      if (research.operationalView !== null) {
        research.closeOperational();
      } else {
        research.closeResearch(research.active.id);
      }
      return;
    }
    if (research) {
      if (id === "go-browse") {
        research.setResearchView("browse");
        return;
      }
      if (id === "go-sql") {
        research.setResearchView("sql");
        return;
      }
      if (id === "go-agent") {
        research.setResearchView("agent");
        return;
      }
      if (id === "go-crawls") {
        research.openOperational("crawls");
        return;
      }
      if (id === "go-peer") {
        research.openOperational("peer");
        return;
      }
      if (id === "go-logs") {
        research.openOperational("logs");
        return;
      }
      if (id === "go-network") {
        research.openOperational("network");
        return;
      }
      if (id === "go-views") {
        research.openOperational("views");
        return;
      }
    }
    const destination = destinationFor(id);
    if (destination) void navigate({ to: destination.to });
  });

  return null;
}
