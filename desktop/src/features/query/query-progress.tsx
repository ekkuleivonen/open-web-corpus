import { LoadingProgress } from "@/components/loading-progress";

export function QueryProgress({ startedAt, onCancel }: { startedAt: number; onCancel: () => void }) {
  return <LoadingProgress startedAt={startedAt} label="Running query…" onCancel={onCancel} />;
}
