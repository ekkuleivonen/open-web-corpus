import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Layers } from "lucide-react";
import { type RefObject, useEffect, useEffectEvent } from "react";
import { AgentIcon } from "@/components/icons/agent-icon";
import { Button } from "@/components/ui/button";
import { type HarnessInfo, agentBridge } from "@/features/agent/bridge";
import { Tooltip } from "./panel";
import { type Pick, useHighlight } from "./use-highlight";

const HARNESS_STALE_MS = 30_000;

export function HighlightMenu({
  content,
  onView,
  onAsk,
}: {
  content: RefObject<HTMLElement | null>;
  onView: (pick: Pick) => void;
  onAsk: (pick: Pick) => void;
}) {
  const { pick, drop } = useHighlight(content);
  const queryClient = useQueryClient();
  const harnesses = useQuery({
    queryKey: ["agent", "harnesses"],
    queryFn: () => agentBridge.harnesses(false),
    networkMode: "always",
    staleTime: HARNESS_STALE_MS,
    retry: false,
  });
  const recheck = useEffectEvent(() => {
    const state = queryClient.getQueryState<HarnessInfo[]>(["agent", "harnesses"]);
    if (state?.fetchStatus === "fetching") return;
    const fresh =
      state?.status === "success" &&
      !state.isInvalidated &&
      Date.now() - state.dataUpdatedAt < HARNESS_STALE_MS;
    if (fresh) return;
    const hadAvailable = state?.status === "success" && Boolean(state.data?.some((harness) => harness.available));
    void queryClient
      .fetchQuery({
        queryKey: ["agent", "harnesses"],
        queryFn: () => agentBridge.harnesses(!hadAvailable),
        networkMode: "always",
        staleTime: 0,
        retry: false,
      })
      .catch(() => {});
  });
  useEffect(() => {
    if (pick?.parsed) recheck();
  }, [pick?.range, pick?.parsed]);
  const fresh =
    harnesses.status === "success" &&
    !harnesses.isStale &&
    Date.now() - harnesses.dataUpdatedAt < HARNESS_STALE_MS;
  const canView = Boolean(
    pick?.parsed && fresh && harnesses.data.some((harness) => harness.available),
  );
  if (!pick) return null;
  return (
    <Tooltip anchor={pick.anchor} onClose={drop}>
      {canView && (
        <>
          <Button
            type="button"
            size="xs"
            variant="ghost"
            className="font-medium text-foreground"
            title="Your AI reads what you highlighted and checks other saved pages of this site"
            onClick={() => {
              drop();
              onView(pick);
            }}
          >
            <Layers />
            Make into a view
          </Button>
          <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-border" />
        </>
      )}
      <Button
        type="button"
        size="xs"
        variant="ghost"
        className="text-muted-foreground hover:text-foreground"
        onClick={() => {
          drop();
          onAsk(pick);
        }}
      >
        <AgentIcon />
        Ask
      </Button>
    </Tooltip>
  );
}
