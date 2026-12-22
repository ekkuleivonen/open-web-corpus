import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useOptionalTabs } from "@/app/tabs";
import { canBrowseReload } from "@/app/tabs-state";
import type { Scope } from "@/lib/control";
import { useMenuEvents } from "@/lib/native";
import { destinationFor } from "./navigation";
import { openNewCrawl } from "./session";

export function MenuCommands({ scope }: { scope: Scope }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const tabs = useOptionalTabs();

  useMenuEvents((id) => {
    if (id === "refresh") {
      if (tabs && canBrowseReload(tabs.active)) {
        tabs.reloadBrowse(tabs.active.id);
        return;
      }
      void queryClient.invalidateQueries({ predicate: (query) => !query.meta?.skipRefresh });
      return;
    }
    if (id === "new-crawl") {
      openNewCrawl(scope);
      return;
    }
    if (tabs) {
      if (id === "go-browse") {
        tabs.focusOrOpenBrowseTab();
        return;
      }
      if (id === "go-sql") {
        tabs.focusOrOpenSqlTab();
        return;
      }
      if (id === "go-agent") {
        tabs.focusOrOpenAgentTab();
        return;
      }
      if (id === "go-crawls") {
        tabs.openUtilityTab("crawls");
        return;
      }
      if (id === "go-peer") {
        tabs.openUtilityTab("peer");
        return;
      }
      if (id === "go-logs") {
        tabs.openUtilityTab("logs");
        return;
      }
      if (id === "go-network") {
        tabs.openUtilityTab("network");
        return;
      }
      if (id === "go-views") {
        tabs.openUtilityTab("views");
        return;
      }
    }
    const destination = destinationFor(id);
    if (destination) void navigate({ to: destination.to });
  });

  return null;
}
