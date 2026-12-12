import { useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useMenuEvents } from "@/lib/native";
import { destinationFor } from "./navigation";

export function MenuCommands() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();

  useMenuEvents((id) => {
    if (id === "refresh") {
      void queryClient.invalidateQueries();
      return;
    }
    const destination = destinationFor(id);
    if (destination) void navigate({ to: destination.to });
  });

  return null;
}
