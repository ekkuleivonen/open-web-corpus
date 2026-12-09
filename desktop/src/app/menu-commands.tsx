import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { setNewCrawlOpen } from "@/features/crawls/new-crawl-dialog";
import { type MenuCommand, useMenuCommands } from "@/lib/native";

const destinations = {
  "go-query": "/",
  "go-crawls": "/crawls",
  "go-peers": "/peers",
  "go-requests": "/admin/requests",
  "go-removals": "/admin/removals",
  "go-members": "/admin/members",
  "go-record": "/admin/record",
} as const;

export function MenuCommands() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();

  useMenuCommands((command: MenuCommand) => {
    switch (command) {
      case "refresh":
        void queryClient.invalidateQueries();
        return;
      case "new-crawl":
        setNewCrawlOpen(true);
        return;
      default:
        void navigate({ to: destinations[command] });
    }
  });

  return null;
}
