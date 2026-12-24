import type { ReactNode } from "react";
import { InspectorSection } from "@/components/layout/screen";
import { Timestamp } from "@/components/timestamp";
import type { PeerDetails } from "@/lib/control";

export function RecentLogs({ logs }: { logs: PeerDetails["logs"] }) {
  return (
    <InspectorSection title="Recent logs · newest first">
      {logs == null ? (
        <p>Could not read logs.</p>
      ) : !logs.length ? (
        <p>No recent entries.</p>
      ) : (
        logs.map((line, i) => <Entry key={line + i} line={line} />)
      )}
    </InspectorSection>
  );
}

function Entry({ line }: { line: string }) {
  let label: ReactNode;
  try {
    const fields = JSON.parse(line);
    label = <><Timestamp value={String(fields.timestamp)} exact /> · {String(fields.level)} · {String(fields.message)}</>;
  } catch {
    label = "Unreadable log entry";
  }
  return (
    <details className="text-xs break-all select-text">
      <summary>{label}</summary>
      <pre className="mt-1 whitespace-pre-wrap">{line}</pre>
    </details>
  );
}
