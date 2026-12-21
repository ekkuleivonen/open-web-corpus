import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import type { Scope } from "@/lib/control";
import { useMenuEvents } from "@/lib/native";
import { destinationFor } from "./navigation";
import { openNewCrawl } from "./session";

export function MenuCommands({ scope }: { scope: Scope }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();

  useMenuEvents((id) => {
    if (id === "refresh") {
      void queryClient.invalidateQueries({ predicate: (query) => !query.meta?.skipRefresh });
      return;
    }
    if (id === "new-crawl") {
      openNewCrawl(scope);
      return;
    }
    const destination = destinationFor(id);
    if (destination) void navigate({ to: destination.to });
  });

  return null;
}
