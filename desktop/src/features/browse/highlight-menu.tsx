import { type RefObject, useEffect } from "react";
import { AgentIcon } from "@/components/icons/agent-icon";
import { Button } from "@/components/ui/button";
import { Tooltip } from "./panel";
import { type Pick, useHighlight } from "./use-highlight";

export function useTwinMarks(attribute: "data-twin" | "data-table-twin", pick: Pick | null, kept = false) {
  useEffect(() => {
    const twins = pick?.twins;
    if (!twins) return;
    for (const element of twins.elements) {
      element.setAttribute(attribute, kept ? "kept" : element === twins.picked ? "picked" : "alike");
    }
    return () => {
      for (const element of twins.elements) element.removeAttribute(attribute);
    };
  }, [attribute, pick?.twins, kept]);
}

export function TableMark() {
  return (
    <span aria-hidden="true" className="grid grid-cols-2 gap-[2px]">
      {[0, 1, 2, 3].map((tile) => (
        <span key={tile} className="size-[5px] rounded-[1px] bg-current" />
      ))}
    </span>
  );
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
  useTwinMarks("data-twin", pick);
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
            <TableMark />
            {twins.count === null ? "Table of all like this" : (
              <>
                Table of all <span className="font-mono text-info-foreground tabular-nums">{twins.count}</span>
              </>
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
