import { cn } from "cn";
import { useStatus } from "./queries";

export function PeerIndicator() {
  const { data, isError, isPending } = useStatus();
  const running = Boolean(data?.peer);
  const label = isPending ? "Asking the peer…" : isError ? "Peer unreachable" : running ? "Peer running" : "No peer running";
  const detail = data?.peer?.reach ?? (running ? null : "owc peer start");

  return (
    <div className="flex items-center gap-2 px-2 py-1.5 text-xs">
      <span
        className={cn(
          "size-2 shrink-0 rounded-full",
          running ? "bg-success" : isError ? "bg-destructive" : "bg-muted-foreground/50",
        )}
      />
      <span className="flex min-w-0 flex-col">
        <span className="truncate">{label}</span>
        {detail && <span className="truncate font-mono text-[11px] text-muted-foreground">{detail}</span>}
      </span>
    </div>
  );
}
