import type { ReactNode } from "react";
import { InspectorSection } from "@/components/layout/screen";
import { Timestamp } from "@/components/timestamp";
import type { PeerDetails } from "@/lib/control";

export function RecentLogs({ logs }: { logs: PeerDetails["logs"] }) {
  return (
    <InspectorSection title="Recent logs · newest first">
      <LogEntries logs={logs} />
    </InspectorSection>
  );
}

export function LogEntries({ logs }: { logs: PeerDetails["logs"] }) {
  if (logs == null) return <p>Could not read logs.</p>;
  if (!logs.length) return <p>No recent entries.</p>;
  return logs.map((line, i) => <Entry key={line + i} line={line} />);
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
    <details className="text-xs wrap-anywhere select-text">
      <summary>{label}</summary>
      <pre className="mt-1 whitespace-pre-wrap">{line}</pre>
    </details>
  );
}
