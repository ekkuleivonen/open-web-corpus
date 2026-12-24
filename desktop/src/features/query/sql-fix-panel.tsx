import { diffLines } from "diff";
import { Check, Copy, X } from "lucide-react";
import { useMemo } from "react";
import { Button } from "@/components/ui/button";
import { AssistantMarkdown } from "@/features/agent/markdown";
import type { SqlFix } from "@/features/query/use-sql-fix";
import { copyText } from "@/lib/native";
import { count } from "@/lib/text";

type OpenUrl = (url: string, newResearch?: boolean) => void;

export function SqlFixMessage({ fix, onOpenUrl }: { fix: SqlFix; onOpenUrl: OpenUrl }) {
  if (fix.status === "running") return null;
  if (fix.status === "failed") {
    return <p className="my-2 wrap-anywhere whitespace-pre-wrap text-destructive-foreground select-text">{fix.message}</p>;
  }
  if (fix.proposal.sql) return null;
  return (
    <div className="my-2">
      <AssistantMarkdown compact text={fix.proposal.explanation || "No fix found."} onOpenUrl={onOpenUrl} />
    </div>
  );
}

export function SqlFixPanel({
  fix,
  editorSql,
  onApply,
  onDismiss,
  onOpenUrl,
}: {
  fix: SqlFix;
  editorSql: string;
  onApply: (sql: string) => void;
  onDismiss: () => void;
  onOpenUrl: OpenUrl;
}) {
  if (fix.status !== "ready" || !fix.proposal.sql) return null;
  const { sql, explanation, check } = fix.proposal;

  return (
    <section aria-label="SQL fix" className="max-h-[50%] shrink-0 space-y-2 overflow-auto border-b bg-panel px-4 py-3 text-xs">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <AssistantMarkdown compact text={explanation} onOpenUrl={onOpenUrl} />
        </div>
        <Button type="button" size="icon-xs" variant="ghost" aria-label="Dismiss fix" onClick={onDismiss}>
          <X />
        </Button>
      </div>
      <SqlDiff before={fix.target.sql} after={sql} />
      <div className="flex items-center gap-2">
        {editorSql === fix.target.editorSql ? (
          <Button type="button" size="xs" variant="outline" onClick={() => onApply(sql)}>
            <Check />
            Apply
          </Button>
        ) : (
          <Button type="button" size="xs" variant="outline" onClick={() => copyText(sql)}>
            <Copy />
            Copy
          </Button>
        )}
        {check ? (
          <span className="text-muted-foreground">
            {typeof check.totalRows === "number" ? count(check.totalRows, "row") : `${check.returnedRows ?? 0}+ rows`}
          </span>
        ) : (
          <span className="text-warning-foreground">Not checked</span>
        )}
      </div>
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
