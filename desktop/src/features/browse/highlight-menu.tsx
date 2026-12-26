import { Layers } from "lucide-react";
import type { RefObject } from "react";
import { AgentIcon } from "@/components/icons/agent-icon";
import { Button } from "@/components/ui/button";
import { Tooltip } from "./panel";
import { type Pick, useHighlight } from "./use-highlight";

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
  if (!pick) return null;
  return (
    <Tooltip anchor={pick.anchor} onClose={drop}>
      {pick.parsed && (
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
