import { diffLines } from "diff";
import { Check, Copy, X } from "lucide-react";
import { useMemo } from "react";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { AssistantMarkdown } from "@/features/agent/markdown";
import type { SqlFix } from "@/features/query/use-sql-fix";
import { copyText } from "@/lib/native";
import { count } from "@/lib/text";

export type SqlFixPanelProps = {
  fix: SqlFix;
  editorSql: string;
  onApply: (sql: string) => void;
  onDismiss: () => void;
  onOpenUrl: (url: string, newResearch?: boolean) => void;
};

export function SqlFixPanel({ fix, editorSql, onApply, onDismiss, onOpenUrl }: SqlFixPanelProps) {
  const proposal = fix.status === "ready" ? fix.proposal : null;
  const proposed = proposal?.sql ?? null;

  return (
    <section aria-label="SQL fix" className="max-h-[50%] shrink-0 space-y-2 overflow-auto border-b bg-panel px-4 py-3 text-xs">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          {fix.status === "running" && (
            <span role="status" className="inline-flex items-center gap-2 text-muted-foreground">
              <LoadingTiles />
              Fixing…
            </span>
          )}
          {fix.status === "failed" && (
            <p role="alert" className="wrap-anywhere whitespace-pre-wrap text-destructive-foreground select-text">
              {fix.message}
            </p>
          )}
          {proposal && (proposal.explanation || !proposed) && (
            <AssistantMarkdown compact text={proposal.explanation || "No fix found."} onOpenUrl={onOpenUrl} />
          )}
        </div>
        <Button
          type="button"
          size="icon-xs"
          variant="ghost"
          aria-label={fix.status === "running" ? "Cancel fix" : "Dismiss fix"}
          onClick={onDismiss}
        >
          <X />
        </Button>
      </div>

      {proposal && proposed && (
        <>
          <SqlDiff before={fix.target.sql} after={proposed} />
          <div className="flex items-center gap-2">
            {editorSql === fix.target.editorSql ? (
              <Button type="button" size="xs" onClick={() => onApply(proposed)}>
                <Check />
                Apply
              </Button>
            ) : (
              <Button type="button" size="xs" variant="outline" onClick={() => copyText(proposed)}>
                <Copy />
                Copy
              </Button>
            )}
            {proposal.check ? (
              <span className="text-muted-foreground">
                {typeof proposal.check.totalRows === "number"
                  ? count(proposal.check.totalRows, "row")
                  : `${proposal.check.returnedRows ?? 0}+ rows`}
              </span>
            ) : (
              <span className="text-warning-foreground">Not checked</span>
            )}
          </div>
        </>
      )}
    </section>
  );
}

function SqlDiff({ before, after }: { before: string; after: string }) {
  const parts = useMemo(() => diffLines(`${before.trimEnd()}\n`, `${after.trimEnd()}\n`), [before, after]);
  return (
    <pre
      aria-label="Proposed change"
      className="overflow-x-auto rounded-lg border bg-background py-2 font-mono text-xs leading-relaxed select-text"
    >
      {parts.flatMap((part, partIndex) =>
        part.value
          .replace(/\n$/, "")
          .split("\n")
          .map((line, lineIndex) => {
            const key = `${partIndex}-${lineIndex}`;
            if (part.added) {
              return (
                <ins key={key} className="block bg-success/10 px-3 no-underline">
                  {`+ ${line}`}
                </ins>
              );
            }
            if (part.removed) {
              return (
                <del key={key} className="block bg-destructive/10 px-3 text-muted-foreground no-underline">
                  {`- ${line}`}
                </del>
              );
            }
            return (
              <span key={key} className="block px-3">
                {`  ${line}`}
              </span>
            );
          }),
      )}
    </pre>
  );
}
