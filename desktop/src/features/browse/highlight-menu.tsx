import { Table2 } from "lucide-react";
import { type RefObject, useEffect } from "react";
import { AgentIcon } from "@/components/icons/agent-icon";
import { Button } from "@/components/ui/button";
import { Tooltip } from "./panel";
import { type Pick, useHighlight } from "./use-highlight";

export function useTwinTint(name: "owc-alike" | "owc-table" | "owc-source", elements: readonly Element[] | undefined) {
  useEffect(() => {
    if (!elements?.length || typeof CSS === "undefined" || !("highlights" in CSS)) return;
    const ranges = elements.map((element) => {
      const range = element.ownerDocument.createRange();
      range.selectNodeContents(element);
      return range;
    });
    CSS.highlights.set(name, new Highlight(...ranges));
    return () => void CSS.highlights.delete(name);
  }, [name, elements]);
}

export function HighlightMenu({
  content,
  onTable,
  onAsk,
}: {
  content: RefObject<HTMLElement | null>;
  onTable: (pick: Pick) => void;
  onAsk: (pick: Pick) => void;
}) {
  const { pick, drop } = useHighlight(content);
  useTwinTint("owc-alike", pick?.twins?.alike);
  if (!pick) return null;
  const { twins } = pick;
  return (
    <Tooltip anchor={pick.anchor} onClose={drop}>
      {twins && (
        <>
          <Button
            type="button"
            size="xs"
            variant="ghost"
            className="font-medium text-foreground"
            onClick={() => {
              drop();
              onTable(pick);
            }}
          >
            <Table2 />
            Make into a table
            {twins.count !== null && (
              <span className="font-mono font-normal text-muted-foreground tabular-nums">{twins.count}</span>
            )}
          </Button>
          <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-border" />
        </>
      )}
      <Button
        type="button"
        size="xs"
        variant="ghost"
        className="text-muted-foreground"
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
